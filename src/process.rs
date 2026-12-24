//! A single deadline covers startup, execution, output collection and rechecks.
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, SyncSender, sync_channel},
    thread,
    time::{Duration, Instant},
};

pub const OUTPUT_CAP: usize = 8192;
const LINE_CAP: u64 = 16384;

pub fn remaining(end: Instant) -> Result<Duration> {
    end.checked_duration_since(Instant::now())
        .context("time budget exhausted, increase --timeout-ms")
}

struct Process(Child);

impl Process {
    fn finish(mut self, end: Instant) -> Result<u8> {
        loop {
            if let Some(status) = self.0.try_wait()? {
                return Ok(status.code().context("target terminated by signal")? as u8);
            }
            thread::sleep(remaining(end)?.min(Duration::from_millis(2)));
        }
    }

    fn spawn(argv: &[String], interactive: bool) -> Result<Self> {
        let child = Command::new(&argv[0])
            .args(&argv[1..])
            .process_group(0)
            .stdin(if interactive {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("cannot launch {:?}", argv[0]))?;
        Ok(Self(child))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // The child leads a new process group. Reap workers and close inherited
        // pipes on every return path, including malformed input and timeout.
        unsafe {
            libc::killpg(self.0.id() as libc::pid_t, libc::SIGKILL);
        }
        let _ = self.0.wait();
    }
}

fn drain(mut reader: impl Read + Send + 'static) -> Receiver<std::io::Result<String>> {
    let (tx, rx) = sync_channel(1);
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = (|| {
            reader
                .by_ref()
                .take((OUTPUT_CAP + 1) as u64)
                .read_to_end(&mut bytes)?;
            let mut text =
                String::from_utf8_lossy(&bytes[..bytes.len().min(OUTPUT_CAP)]).into_owned();
            if bytes.len() > OUTPUT_CAP {
                text.push_str(" [truncated at 8192 bytes]");
                std::io::copy(&mut reader, &mut std::io::sink())?;
            }
            Ok(text.trim().to_owned())
        })();
        let _ = tx.send(result);
    });
    rx
}

pub fn execute(argv: &[String], end: Instant) -> Result<(u8, String)> {
    remaining(end)?;
    let mut child = Process::spawn(argv, false)?;
    let out = drain(child.0.stdout.take().unwrap());
    let err = drain(child.0.stderr.take().unwrap());
    let code = child.finish(end)?;
    let mut streams = Vec::new();
    for stream in [err, out] {
        let s = stream
            .recv_timeout(remaining(end)?)
            .context("target did not close output before the deadline")??;
        if !s.is_empty() {
            streams.push(s);
        }
    }
    Ok((code, streams.join("\n")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    id: u32,
    ok: bool,
    reason: Option<String>,
}

pub struct Adapter {
    child: Process,
    requests: SyncSender<(u32, Value)>,
    responses: Receiver<Result<Option<Response>>>,
    error: Receiver<std::io::Result<String>>,
    id: u32,
    end: Instant,
}

// Keep both pipe operations on a worker so a blocked write also honors the
// deadline. Closing requests ends the stream and gives the adapter EOF.
fn exchange(
    mut input: impl Write,
    mut output: impl BufRead,
    requests: Receiver<(u32, Value)>,
    responses: &SyncSender<Result<Option<Response>>>,
) -> Result<()> {
    for (id, value) in requests {
        writeln!(input, "{{\"id\":{id},\"input\":{value}}}")?;
        input.flush()?;
        let mut line = Vec::new();
        let len = output
            .by_ref()
            .take(LINE_CAP + 1)
            .read_until(b'\n', &mut line)?;
        ensure!(len > 0, "adapter closed stdout before returning a result");
        ensure!(
            len as u64 <= LINE_CAP && line.ends_with(b"\n"),
            "expected one newline-terminated JSON response within 16384 bytes"
        );
        let response = serde_json::from_slice(&line)
            .context("invalid adapter output, expected id, ok and optional reason")?;
        if responses.send(Ok(Some(response))).is_err() {
            return Ok(());
        }
    }
    drop(input);
    ensure!(
        output.fill_buf()?.is_empty(),
        "adapter returned extra output"
    );
    Ok(())
}

impl Adapter {
    pub fn start(argv: &[String], end: Instant) -> Result<Self> {
        remaining(end)?;
        let mut child = Process::spawn(argv, true)?;
        let error = drain(child.0.stderr.take().unwrap());
        let output = BufReader::new(child.0.stdout.take().unwrap());
        let input = child.0.stdin.take().unwrap();
        let (requests, rx) = sync_channel(1);
        let (tx, responses) = sync_channel(1);
        thread::spawn(move || {
            let result = exchange(input, output, rx, &tx);
            let _ = tx.send(result.map(|()| None));
        });
        Ok(Self {
            child,
            requests,
            responses,
            error,
            id: 0,
            end,
        })
    }

    pub fn check(&mut self, input: Value) -> Result<Option<String>> {
        remaining(self.end)?;
        self.id += 1;
        self.requests
            .send((self.id, input))
            .context("adapter input closed")?;
        let reply = match self
            .responses
            .recv_timeout(remaining(self.end)?)
            .context("adapter did not respond before the deadline, flush each JSON line")?
        {
            Ok(reply) => reply.context("adapter ended early")?,
            Err(e) => {
                if let Ok(Ok(s)) = self.error.try_recv()
                    && !s.is_empty()
                {
                    bail!("{e}: {}", s.chars().take(300).collect::<String>());
                }
                return Err(e);
            }
        };
        ensure!(
            reply.id == self.id,
            "adapter returned id {}, expected {}",
            reply.id,
            self.id
        );
        if reply.ok {
            return Ok(None);
        }
        Ok(Some(
            reply
                .reason
                .filter(|s| !s.trim().is_empty())
                .context("a failing adapter response requires a reason")?,
        ))
    }

    pub fn finish(self) -> Result<()> {
        drop(self.requests);
        let last = self
            .responses
            .recv_timeout(remaining(self.end)?)
            .context("adapter must exit on EOF before the deadline")??;
        ensure!(last.is_none(), "unexpected adapter response");
        let code = self.child.finish(self.end)?;
        ensure!(code == 0, "adapter exited with code {code}");
        Ok(())
    }
}
