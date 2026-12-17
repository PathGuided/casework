use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::symlink,
    process::Command,
    time::{Duration, Instant},
};
use tempfile::{TempDir, tempdir};

fn run(dir: &TempDir, argv: &[&str], code: i32) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_casework"))
        .current_dir(dir)
        .env("CASEWORK_HOME", dir.path().join("state"))
        .arg("--json")
        .args(argv)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn optional_directory_preserves_source_and_replays_after_fix() {
    let dir = tempdir().unwrap();
    let fixture = dir.path().join("my example");
    fs::create_dir(&fixture).unwrap();
    fs::write(fixture.join("document"), "original").unwrap();
    let program = dir.path().join("import");
    fs::write(
        &program,
        r#"
        test "$(basename "$1")" = "my example" || exit 4
        test "$(cat "$1/document")" = original || exit 5
        echo edited > "$1/document"
        test -d "$1/attachments" || { echo "missing attachments" >&2; exit 6; }
    "#,
    )
    .unwrap();
    let result = run(
        &dir,
        &[
            "check",
            "optional-dir",
            "--fixture",
            "my example",
            "--path",
            "attachments",
            "--",
            "sh",
            "import",
            "{fixture}",
        ],
        1,
    );
    assert_eq!(result["status"], "failed");
    assert_eq!(result["input"], "absent");
    assert_eq!(result["actual"], 6);
    assert_eq!(result["diagnostic"], "missing attachments");
    assert_eq!(result["reproduced"], "3/3");
    assert_eq!(
        fs::read_to_string(fixture.join("document")).unwrap(),
        "original"
    );
    assert!(!fixture.join("attachments").exists());
    let id = result["id"].as_str().unwrap();
    assert_eq!(run(&dir, &["replay", id], 1)["id"], id);
    fs::write(&program, "test -f \"$1/document\"").unwrap();
    assert_eq!(run(&dir, &["replay", id], 0)["status"], "passed");
    assert_eq!(
        run(&dir, &["inspect", id, "--full"], 0)["record"]["failure"]["actual"],
        6
    );
    fs::write(fixture.join("document"), "new input").unwrap();
    assert_eq!(run(&dir, &["replay", id], 1)["status"], "inconclusive");
}

#[test]
fn optional_directory_refuses_unsafe_or_ambiguous_inputs() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("f/media")).unwrap();
    fs::write(root.join("f/media/document"), "keep").unwrap();
    let reject = |path: &str| {
        let r = run(
            &dir,
            &[
                "check",
                "optional-dir",
                "--fixture",
                "f",
                "--path",
                path,
                "--",
                "sh",
                "-c",
                "touch executed",
                "{fixture}",
            ],
            1,
        );
        assert_eq!(r["status"], "inconclusive", "{path}");
        assert!(!root.join("executed").exists());
    };
    reject("media");
    reject("../outside");
    reject("/outside");
    symlink(root, root.join("f/link")).unwrap();
    reject("link");
    assert!(root.join("f/media/document").exists());
}

#[test]
fn boundary_applies_inclusive_limit_and_catches_off_by_one() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("recipe.json"),
        json!({"kind":"boundary","limit":10,"command":["test","{value}","-le","10"]}).to_string(),
    )
    .unwrap();
    assert_eq!(run(&dir, &["run", "recipe.json"], 0)["cases"], 3);
    let bad = run(
        &dir,
        &[
            "check", "boundary", "--limit", "10", "--", "test", "{value}", "-lt", "10",
        ],
        1,
    );
    assert_eq!(bad["input"], 10);
    let after = run(
        &dir,
        &[
            "check", "boundary", "--limit", "10", "--", "test", "{value}", "-le", "11",
        ],
        1,
    );
    assert_eq!(after["input"], 11);
    assert_eq!(after["expected"], 1);
    assert_eq!(after["actual"], 0);
}

#[test]
fn broken_control_and_unstable_failure_never_become_findings() {
    let dir = tempdir().unwrap();
    let check = |script| {
        run(
            &dir,
            &[
                "check", "boundary", "--limit", "2", "--", "sh", "-c", script, "case", "{value}",
            ],
            1,
        )
    };
    assert_eq!(check("exit 1")["status"], "inconclusive");
    let flaky = check(r#"if test "$1" = 2 && test ! -e seen; then touch seen; exit 1; fi; exit 0"#);
    assert_eq!(flaky["status"], "inconclusive");
    assert!(flaky.get("id").is_none());
    assert_eq!(run(&dir, &[], 0)["savedCasesHere"], 0);
}

#[test]
fn malformed_flag_and_recipe_cannot_silently_disable_checks() {
    let dir = tempdir().unwrap();
    let err = run(&dir, &["check", "boundary", "--typo"], 2);
    assert_eq!(err["status"], "usage_error");
    fs::write(
        dir.path().join("bad.json"),
        r#"{"kind":"boundary","limit":2,"over_typo":8,"command":["test","{value}","-le","2"]}"#,
    )
    .unwrap();
    assert_eq!(run(&dir, &["run", "bad.json"], 1)["status"], "inconclusive");
}

#[test]
fn deadline_stops_target_and_descendant_holding_output() {
    let dir = tempdir().unwrap();
    let now = Instant::now();
    let r = run(
        &dir,
        &[
            "--timeout-ms",
            "100",
            "check",
            "boundary",
            "--limit",
            "1",
            "--",
            "sh",
            "-c",
            "sleep 30 & wait",
            "{value}",
        ],
        1,
    );
    assert_eq!(r["status"], "inconclusive");
    assert!(now.elapsed() < Duration::from_secs(5));
}

fn integers(dir: &TempDir, source: &str, code: i32) -> Value {
    run(
        dir,
        &[
            "check", "integers", "--min", "-5", "--max", "500", "--cases", "20", "--seed", "7",
            "--", "python3", "-u", "-c", source,
        ],
        code,
    )
}

#[test]
fn integers_reduce_and_replay_a_witness() {
    let dir = tempdir().unwrap();
    let fail = integers(
        &dir,
        r#"
import sys,json
for line in sys.stdin:
    row=json.loads(line)
    print(json.dumps(dict(id=row["id"],ok=row["input"]<37,reason="limit exceeded")))
"#,
        1,
    );
    assert_eq!(fail["input"], 37);
    assert_eq!(fail["reproduced"], "3/3");
    let id = fail["id"].as_str().unwrap();
    let replay = run(&dir, &["replay", id], 1);
    assert_eq!(replay["input"], 37);
    assert_eq!(replay["cases"], 2);
    assert_eq!(replay["id"], id);
    assert_eq!(run(&dir, &[], 0)["savedCasesHere"], 1);
}

#[test]
fn integers_use_repeatable_samples_inside_the_requested_range() {
    let dir = tempdir().unwrap();
    let sample = || {
        let out = integers(
            &dir,
            r#"
import sys,json
with open("inputs","w") as f:
    for line in sys.stdin:
        row=json.loads(line)
        print(row["input"],file=f)
        print(json.dumps(dict(id=row["id"],ok=True)))
"#,
            0,
        );
        assert_eq!(out["cases"], 22);
        fs::read_to_string(dir.path().join("inputs")).unwrap()
    };
    let inputs = sample();
    assert_eq!(inputs, sample());
    let v: Vec<i32> = inputs.lines().map(|n| n.parse().unwrap()).collect();
    assert_eq!(v.len(), 22);
    assert_eq!(&v[..2], &[-5, 500]);
    assert!(v[2..].iter().all(|n| (-5..=500).contains(n)));
    assert!(v[2..].iter().any(|n| (-4..500).contains(n)));
}

#[test]
fn integers_reject_wrong_ids_and_adapters_that_crash_after_replying() {
    let dir = tempdir().unwrap();
    for source in [
        r#"print('{"id":0,"ok":true}')"#,
        r#"
import sys,json
for line in sys.stdin:
    print(json.dumps(dict(id=json.loads(line)["id"],ok=True)))
sys.exit(3)
"#,
    ] {
        let r = integers(&dir, source, 1);
        assert_eq!(r["status"], "inconclusive");
        assert!(r.get("id").is_none());
    }
}

#[test]
fn different_causes_across_fresh_adapters_are_inconclusive() {
    let dir = tempdir().unwrap();
    let out = integers(
        &dir,
        r#"
import sys,json,pathlib
first = not pathlib.Path("ran").exists()
pathlib.Path("ran").touch()
for line in sys.stdin:
    row = json.loads(line)
    print(json.dumps(dict(id=row["id"],ok=row["input"]<0,reason="first" if first else "different")))
"#,
        1,
    );
    assert_eq!(out["status"], "inconclusive");
    assert!(out.get("id").is_none());
}
