mod cli;
mod data;
mod engine;
mod fixture;
mod isolate;
mod latency;
mod process;
mod security;

use anyhow::{Context, Result, ensure};
use clap::{Parser, error::ErrorKind};
use cli::{Action, Cli, Recipe, combinations, plain};
use engine::{Failure, Input, Outcome};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn state_dir() -> Result<PathBuf> {
    let base = env::var_os("CASEWORK_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("XDG_STATE_HOME").map(|v| PathBuf::from(v).join("casework")))
        .or_else(|| env::var_os("HOME").map(|v| PathBuf::from(v).join(".local/state/casework")))
        .context("set CASEWORK_HOME to an absolute private directory")?;
    ensure!(base.is_absolute(), "set an absolute CASEWORK_HOME");
    let key = Sha256::digest(env::current_dir()?.as_os_str().as_encoded_bytes());
    Ok(base.join(format!("{key:x}")))
}

fn read_file(path: &Path) -> Result<Vec<u8>> {
    ensure!(
        path.is_file(),
        "expected a regular file at {}",
        path.display()
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(262145).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 262144, "file exceeds 256 KiB");
    Ok(bytes)
}

#[derive(Serialize, Deserialize)]
struct Record {
    version: String,
    recipe: Recipe,
    fixture_digest: Option<String>,
    failure: Failure,
    cases: usize,
}

fn save(record: &Record) -> Result<String> {
    let dir = state_dir()?;
    let bytes = serde_json::to_vec(record)?;
    ensure!(
        bytes.len() <= 262144,
        "failure record exceeds 256 KiB, use shorter arguments"
    );
    let id = format!("{:x}", Sha256::digest(&bytes))[..20].to_string();
    fs::create_dir_all(&dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
    std::io::Write::write_all(&mut tmp, &bytes)?;
    tmp.persist(dir.join(format!("{id}.json")))?;
    Ok(id)
}

fn load(id: &str) -> Result<Record> {
    ensure!(
        id.len() == 20 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "use a 20-character case ID"
    );
    let bytes = read_file(&state_dir()?.join(format!("{id}.json")))
        .context("case unavailable here, use its original working directory and CASEWORK_HOME")?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)).starts_with(id),
        "saved case changed"
    );
    let record: Record = serde_json::from_slice(&bytes)?;
    ensure!(
        record.version == VERSION,
        "case requires Casework {}",
        record.version
    );
    ensure!(
        !matches!(record.recipe, Recipe::OptionalDir { .. }) || record.fixture_digest.is_some(),
        "saved case has no fixture digest, run a fresh check"
    );
    Ok(record)
}

fn short(s: &str) -> String {
    let mut text = s.chars().take(360).collect::<String>();
    if s.len() > text.len() {
        text.push_str("… [truncated]");
    }
    text
}

// A run can stop at the first failure. Integer draws may repeat, so the
// number of requests cannot establish coverage of the integer range.
fn scope(recipe: &Recipe, cases: usize, failed: bool) -> &'static str {
    let complete = match recipe {
        Recipe::OptionalDir { .. } => cases == 2,
        Recipe::Boundary { .. } => cases == 3,
        Recipe::Integers { .. } => false,
        Recipe::Isolate { .. } => return "singleton",
        Recipe::Combinations { vary, .. } => combinations(vary).ok() == Some(cases as u64),
    };
    if complete {
        "complete"
    } else if failed {
        "partial"
    } else {
        "sampled"
    }
}

fn finding(id: &str, r: &Record, full: bool) -> Value {
    let mut v = json!({
        "status": "failed",
        "id": id,
        "check": r.recipe.name(),
        "scope": scope(&r.recipe, r.cases, true),
        "cases": r.cases,
        "reproduced": "3/3",
        "input": r.failure.input,
        "expected": r.failure.expected,
        "actual": r.failure.actual,
        "diagnostic": short(&r.failure.diagnostic)
    });
    describe_combinations(&mut v, &r.recipe, r.cases, Some(&r.failure.input));
    v["help"] = json!([
        format!("casework replay {id}"),
        format!("casework inspect {id} --full")
    ]);
    if full {
        v["record"] = json!(r);
    }
    v
}

fn describe_combinations(v: &mut Value, recipe: &Recipe, run: usize, input: Option<&Input>) {
    let Recipe::Combinations { vary, .. } = recipe else {
        return;
    };
    // Each case of this check is a different combination, so none counts twice.
    v["combinations"] = json!({"run": run, "total": combinations(vary).ok()});
    let Some(Input::Values(input)) = input else {
        return;
    };
    v["control"] = json!(engine::control_values(vary));
    let needed: Vec<_> = vary
        .iter()
        .filter(|i| input.get(&i.name) != i.values.first())
        .collect();
    v["needed"] = needed.iter().map(|i| i.name.as_str()).collect();
    let values: Vec<_> = needed
        .iter()
        .map(|i| format!("{}={}", i.name, plain(&input[&i.name])))
        .collect();
    v["cause"] = if let [one] = values.as_slice() {
        json!(format!(
            "{one} is enough to fail with every other input at its control value"
        ))
    } else {
        json!(format!(
            "{} are needed together, the check passes when any one of them returns to its control value",
            values.join(" and ")
        ))
    };
}

fn home() -> Result<Value> {
    let mut saved = Vec::new();
    let dir = state_dir()?;
    let entries = match fs::read_dir(dir) {
        Ok(entries) => Some(entries),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err).context("cannot list cases, check CASEWORK_HOME"),
    };
    if let Some(entries) = entries {
        for entry in entries {
            let entry = entry.context("cannot read case history")?;
            let p = entry.path();
            if p.extension().is_some_and(|s| s == "json")
                && let Some(id) = p.file_stem().and_then(|s| s.to_str())
                && id.len() == 20
                && id.bytes().all(|b| b.is_ascii_hexdigit())
            {
                saved.push((
                    entry.metadata().and_then(|m| m.modified()).ok(),
                    id.to_owned(),
                ));
            }
        }
    }
    saved.sort_unstable_by(|a, b| b.cmp(a));
    Ok(json!({
        "tool": "casework",
        "version": VERSION,
        "executable": env::current_exe().ok(),
        "purpose": "Check a program's behavior on small input changes and replay failures.",
        "savedCasesHere": saved.len(),
        "recent": saved.iter().take(3).map(|(_,id)|id).collect::<Vec<_>>(),
        "data": ["columns — inspect field values", "edit — preview and export changes", "group — count identical rows"],
        "checks": [
            "optional-dir — empty vs absent",
            "boundary — below, at and above a maximum",
            "integers — generate and reduce JSON Lines cases",
            "combinations — vary several named inputs together",
            "isolate — find independent failing units in groups",
            "latency — measure p50/p95/p99 latency against budgets and baselines",
            "security — deterministic secret, TLS, and risky-sink audit"
        ],
        "help": [
            "casework check optional-dir --fixture <dir> --path <relative-dir> -- <command> {fixture}",
            "casework check boundary --limit <n> -- <command> {value}",
            "casework check integers --help",
            "casework check combinations --help",
            "casework check isolate --help",
            "casework run <recipe.json>",
            "casework replay <id>",
            "casework recheck <id>"
        ]
    }))
}

fn pool_report(recipe: Recipe, report: isolate::Report, full: bool) -> Result<(u8, Value)> {
    let cases = report.probes + 1;
    let mut isolated = Vec::new();
    let mut help = Vec::new();
    for failure in report.failures {
        let record = Record {
            version: VERSION.into(),
            recipe: recipe.clone(),
            fixture_digest: None,
            failure,
            cases,
        };
        let id = save(&record)?;
        let Input::Units(names) = &record.failure.input else {
            unreachable!()
        };
        let reason = &record.failure.diagnostic;
        isolated.push(json!({
            "unit": names[0], "id": id,
            "diagnostic": if full { reason.clone() } else { short(reason) }
        }));
        if help.is_empty() {
            help.push(format!("casework replay {id}"));
            help.push(format!("casework recheck {id}"));
        }
    }
    let partial = !report.unresolved.is_empty();
    let status = if !isolated.is_empty() {
        "failed"
    } else if partial {
        "inconclusive"
    } else {
        "passed"
    };
    let mut result = json!({
        "check": "isolate", "status": status, "scope": if partial { "partial" } else { "pooled" },
        "cases": cases, "probes": report.probes, "failures": isolated.len(),
        "isolated": isolated, "passingPools": report.passing, "unresolved": report.unresolved,
        "requests": cases + 4 * isolated.len(),
    });
    if !isolated.is_empty() {
        result["reproduced"] = json!("3/3");
    }
    if partial {
        result["hint"] = json!(
            "Probe budget exhausted. Increase --probes or check the unresolved units separately."
        );
        help.push("casework check isolate --help".into());
    }
    if !help.is_empty() {
        result["help"] = json!(help);
    }
    Ok((u8::from(status != "passed"), result))
}

fn run(cli: Cli) -> Result<(u8, Value)> {
    let mut replay = None;
    let mut recheck = None;
    let mut expected_digest = None;
    let recipe = match cli.action {
        None => return Ok((0, home()?)),
        Some(Action::Edit {
            file,
            plan,
            output,
            snapshot,
        }) => {
            return data::report(
                data::edit(
                    &file,
                    &plan,
                    output.as_deref(),
                    snapshot.as_deref(),
                    cli.full,
                ),
                "edit",
            );
        }
        Some(Action::Columns { file }) => {
            return data::report(data::columns(&file, cli.full), "columns");
        }
        Some(Action::Group { file }) => return data::report(data::group(&file, cli.full), "group"),
        Some(Action::Latency {
            samples,
            warmup,
            expect_exit,
            p50_ms,
            p95_ms,
            p99_ms,
            max_ms,
            baseline,
            command,
        }) => {
            let deadline = Instant::now() + Duration::from_millis(cli.timeout_ms);
            return latency::run(
                latency::LatencyConfig {
                    samples,
                    warmup,
                    expect_exit,
                    p50_ms,
                    p95_ms,
                    p99_ms,
                    max_ms,
                    baseline: baseline.as_deref(),
                    command: &command,
                    full: cli.full,
                },
                deadline,
            );
        }
        Some(Action::Security {
            root,
            files,
            fail_on,
            ignore_rule,
        }) => {
            let threshold = security::Severity::parse(&fail_on)?;
            return security::run(security::SecurityConfig {
                root: &root,
                files: &files,
                fail_on: threshold,
                ignore_rules: &ignore_rule,
                full: cli.full,
            });
        }
        Some(Action::Check { recipe }) => recipe,
        Some(Action::Run { file }) => {
            serde_json::from_slice(&read_file(&file)?).context("invalid recipe")?
        }
        Some(Action::Inspect { id }) => return Ok((0, finding(&id, &load(&id)?, cli.full))),
        Some(Action::Replay { id }) => {
            let record = load(&id)?;
            expected_digest = record.fixture_digest;
            replay = Some((id, record.failure.input));
            record.recipe
        }
        Some(Action::Recheck { id }) => {
            let record = load(&id)?;
            expected_digest = record.fixture_digest;
            recheck = Some(id);
            record.recipe
        }
    };
    let deadline = Instant::now() + Duration::from_millis(cli.timeout_ms);
    let outcome = engine::run(
        &recipe,
        replay.as_ref().map(|v| &v.1),
        expected_digest.as_deref(),
        deadline,
    )?;
    let (code, mut result) = match outcome {
        Outcome::Pools(report) => pool_report(recipe, report, cli.full)?,
        Outcome::Single {
            cases,
            failure,
            digest,
        } => {
            if let Some(failure) = failure {
                let r = Record {
                    version: VERSION.into(),
                    recipe,
                    fixture_digest: digest,
                    failure,
                    cases,
                };
                let id = match &replay {
                    Some((id, _)) => id.clone(),
                    None => save(&r)?,
                };
                (1, finding(&id, &r, cli.full))
            } else {
                let mut v =
                    json!({"status":"passed","check":recipe.name(),"cases":cases,"failures":0});
                v["scope"] = json!(scope(&recipe, cases, false));
                describe_combinations(&mut v, &recipe, cases, None);
                (0, v)
            }
        }
    };
    if let Some(id) = recheck {
        result["recheckOf"] = json!(id);
    }
    if let Some((id, _)) = replay {
        result["scope"] = json!("replay");
        if code == 0 {
            result["help"] = json!([format!("casework recheck {id}")]);
        }
        result["replayOf"] = json!(id);
        // A replay does not rerun the smaller combinations, and the program may
        // have changed since they passed.
        if let Some(fields) = result.as_object_mut() {
            fields.shift_remove("needed");
            fields.shift_remove("cause");
        }
    }
    Ok((code, result))
}

fn emit(json_mode: bool, object: &Value) {
    if !json_mode && let Ok(text) = toon_format::encode_default(object) {
        println!("{text}");
    } else {
        println!("{object}");
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse().and_then(Cli::validated) {
        Ok(cli) => cli,
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::DisplayVersion | ErrorKind::DisplayHelp
            ) =>
        {
            print!("{err}");
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            let json_mode = env::args_os()
                .take_while(|s| s != "--")
                .any(|s| s == "--json");
            emit(
                json_mode,
                &json!({"status":"usage_error","error":short(&err.to_string()),"help":["casework --help"]}),
            );
            return 2.into();
        }
    };
    let json = cli.json;
    let (code, object) = run(cli).unwrap_or_else(|error| {
        let summary = json!({
            "status": "inconclusive",
            "error": short(&format!("{error:#}")),
            "help": ["casework check --help"]
        });
        (1, summary)
    });
    emit(json, &object);
    code.into()
}
