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
fn empty_history_and_an_unusable_state_location_are_distinct() {
    let dir = tempdir().unwrap();
    assert_eq!(run(&dir, &[], 0)["savedCasesHere"], 0);
    fs::write(dir.path().join("state"), "not a directory").unwrap();
    let err = run(&dir, &[], 1);
    assert_eq!(err["status"], "inconclusive");
    assert!(err.get("savedCasesHere").is_none());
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
    assert_eq!(run(&dir, &["recheck", id], 0)["scope"], "complete");
    fs::write(fixture.join("document"), "new input").unwrap();
    assert_eq!(run(&dir, &["recheck", id], 1)["status"], "inconclusive");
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
fn recheck_after_partial_repair_saves_the_second_failure_separately() {
    let dir = tempdir().unwrap();
    let program = dir.path().join("accept");
    fs::write(&program, r#"test "$1" -ne 10"#).unwrap();
    let first = run(
        &dir,
        &[
            "check", "boundary", "--limit", "10", "--", "sh", "accept", "{value}",
        ],
        1,
    );
    assert_eq!(first["scope"], "partial");
    let id = first["id"].as_str().unwrap();
    fs::write(&program, "exit 0").unwrap();
    let replay = run(&dir, &["replay", id], 0);
    assert_eq!(replay["scope"], "replay");
    assert_eq!(replay["help"], json!([format!("casework recheck {id}")]));
    let second = run(&dir, &["recheck", id], 1);
    assert_eq!(second["recheckOf"], id);
    assert_eq!(second["input"], 11);
    let other = second["id"].as_str().unwrap();
    assert_ne!(id, other);
    assert_eq!(run(&dir, &["inspect", id], 0)["input"], 10);
    assert_eq!(run(&dir, &["inspect", other], 0)["input"], 11);
    fs::write(&program, r#"test "$1" -le 10"#).unwrap();
    let final_run = run(&dir, &["recheck", id], 0);
    assert_eq!(final_run["cases"], 3);
    assert_eq!(final_run["scope"], "complete");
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
        assert_eq!(out["scope"], "sampled");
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

// Fails when the Python expression `broken` is true for the inputs in `i`.
// Appends each request line to the file `requests`.
fn rule(broken: &str) -> String {
    format!(
        r#"
import sys,json
with open("requests","a") as f:
    for line in sys.stdin:
        f.write(line)
        row=json.loads(line)
        i=row["input"]
        print(json.dumps(dict(id=row["id"],ok=not ({broken}),reason="broken")))
"#
    )
}

fn combinations(dir: &TempDir, options: &[&str], source: &str, code: i32) -> Value {
    let mut argv = vec!["check", "combinations"];
    argv.extend(options);
    argv.extend(["--", "python3", "-u", "-c", source]);
    run(dir, &argv, code)
}

#[test]
fn combinations_find_rules_that_fail_together_and_replay_after_a_fix() {
    let dir = tempdir().unwrap();
    let program = dir.path().join("preview.py");
    let write = |rows: &str| {
        fs::write(
            &program,
            format!(
                r#"
import sys,json
for line in sys.stdin:
    r=json.loads(line)
    rows=[False]*r["input"]["invalid"]+[True]*r["input"]["valid"]
    ok=len({rows})==min(r["input"]["valid"],100)
    print(json.dumps(dict(id=r["id"],ok=ok,reason="wrong row count")))
"#
            ),
        )
        .unwrap();
    };
    write("[r for r in rows[:100] if r]");
    let check = |code| {
        run(
            &dir,
            &[
                "check",
                "combinations",
                "--vary",
                "valid=0,1,99,100,101",
                "--vary",
                "invalid=0,1",
                "--",
                "python3",
                "-u",
                "preview.py",
            ],
            code,
        )
    };
    let fail = check(1);
    assert_eq!(fail["input"], json!({"valid":100,"invalid":1}));
    assert_eq!(fail["needed"], json!(["valid", "invalid"]));
    assert_eq!(fail["control"], json!({"valid":0,"invalid":0}));
    let id = fail["id"].as_str().unwrap();
    let replay = run(&dir, &["replay", id], 1);
    assert_eq!(replay["scope"], "replay");
    assert!(replay.get("needed").is_none());
    assert_eq!(replay["input"], fail["input"]);
    assert_eq!(replay["cases"], 2);
    write("[r for r in rows if r][:100]");
    let replay = run(&dir, &["replay", id], 0);
    assert_eq!(replay["combinations"], json!({"run":2,"total":10}));
    assert_eq!(check(0)["combinations"], json!({"run":10,"total":10}));
    let recheck = run(&dir, &["recheck", id], 0);
    assert_eq!(recheck["scope"], "complete");
    assert_eq!(recheck["combinations"], json!({"run":10,"total":10}));
}

#[test]
fn combinations_reduce_until_no_input_can_return_to_its_control() {
    let dir = tempdir().unwrap();
    let values = (0..=50)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let vary = ["a", "b", "c"].map(|name| format!("{name}={values}"));
    // One sample changes all three inputs. `a` can return to its control value
    // only after `c` has returned.
    let fail = combinations(
        &dir,
        &[
            "--cases", "1", "--vary", &vary[0], "--vary", &vary[1], "--vary", &vary[2],
        ],
        &rule(r#"i["b"]>0 and (i["a"]>0 or i["c"]==0)"#),
        1,
    );
    let requests = fs::read_to_string(dir.path().join("requests")).unwrap();
    let sampled: Value = serde_json::from_str(requests.lines().nth(1).unwrap()).unwrap();
    for name in ["a", "b", "c"] {
        assert_ne!(sampled["input"][name], 0, "{sampled}");
    }
    assert_eq!(fail["needed"], json!(["b"]));
    assert_eq!(
        fail["input"],
        json!({"a":0,"b":sampled["input"]["b"],"c":0})
    );
}

#[test]
fn limited_combinations_are_repeatable_distinct_and_reported() {
    let dir = tempdir().unwrap();
    let log = dir.path().join("requests");
    let sample = |cases: &str| {
        let _ = fs::remove_file(&log);
        let out = combinations(
            &dir,
            &[
                "--cases",
                cases,
                "--vary",
                "a=0,1,2,3",
                "--vary",
                "b=0,1,2,3",
                "--vary",
                "c=0,1,2,3",
            ],
            &rule("False"),
            0,
        );
        let inputs: Vec<[u64; 3]> = fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|line| {
                let row: Value = serde_json::from_str(line).unwrap();
                ["a", "b", "c"].map(|name| row["input"][name].as_u64().unwrap())
            })
            .collect();
        assert_eq!(
            out["combinations"],
            json!({"run":inputs.len(),"total":64}),
            "{cases}"
        );
        let mut distinct = inputs.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), inputs.len());
        inputs
    };
    let changed = |input: &[u64; 3]| input.iter().filter(|&&n| n > 0).count();
    // The control and nine single changes fit, then five samples.
    let inputs = sample("14");
    assert_eq!(inputs, sample("14"));
    assert_eq!(inputs.len(), 15);
    assert!(inputs[1..10].iter().all(|i| changed(i) == 1));
    assert!(inputs[10..].iter().all(|i| changed(i) > 1));
    // Too few cases for the single changes must still reach every input.
    let inputs = sample("8");
    assert!((0..3).all(|n| inputs.iter().any(|i| i[n] > 0)));
    // One less than full coverage, then more than full coverage.
    assert_eq!(sample("62").len(), 63);
    assert_eq!(sample("100").len(), 64);
}

#[test]
fn recheck_preserves_the_seed_and_limited_search_budget() {
    let dir = tempdir().unwrap();
    let program = dir.path().join("check.py");
    let log = dir.path().join("requests");
    fs::write(&program, rule("any(i.values())")).unwrap();
    let first = run(
        &dir,
        &[
            "check",
            "combinations",
            "--cases",
            "2",
            "--seed",
            "91",
            "--vary",
            "a=0,1,2,3",
            "--vary",
            "b=0,1,2,3",
            "--",
            "python3",
            "-u",
            "check.py",
        ],
        1,
    );
    let before = fs::read_to_string(&log).unwrap();
    fs::remove_file(&log).unwrap();
    fs::write(&program, rule("False")).unwrap();
    let recheck = run(&dir, &["recheck", first["id"].as_str().unwrap()], 0);
    assert_eq!(recheck["scope"], "sampled");
    assert_eq!(recheck["combinations"], json!({"run":3,"total":16}));
    let after = fs::read_to_string(&log).unwrap();
    assert_eq!(before.lines().nth(1), after.lines().nth(1));
}

#[test]
fn combinations_recipe_keeps_input_order_and_value_types() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("recipe.json"),
        json!({
            "kind": "combinations",
            "vary": ["zeta=-1,2", "alpha=007,on hold"],
            "command": ["python3", "-u", "-c", rule(r#"i["alpha"]=="on hold""#)]
        })
        .to_string(),
    )
    .unwrap();
    let fail = run(&dir, &["run", "recipe.json"], 1);
    assert_eq!(fail["needed"], json!(["alpha"]));
    let log = dir.path().join("requests");
    let control = r#"{"id":1,"input":{"zeta":-1,"alpha":"007"}}"#;
    let failure = r#"{"id":2,"input":{"zeta":-1,"alpha":"on hold"}}"#;
    assert!(
        fs::read_to_string(&log)
            .unwrap()
            .starts_with(&format!("{control}\n{failure}\n"))
    );
    fs::remove_file(&log).unwrap();
    run(&dir, &["replay", fail["id"].as_str().unwrap()], 1);
    // The replay and its two confirmations.
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        format!("{control}\n{failure}\n").repeat(3)
    );
}

#[test]
fn combinations_reject_ambiguous_inputs() {
    let dir = tempdir().unwrap();
    let source = rule("False");
    for inputs in [
        ["a=0,1", "a=2,3"],
        ["a=0,1", "b=1,1"],
        ["a=0,1", "b=1"],
        ["a=0,1", "b=1,,2"],
        ["a=0,1", "b=1, 2"],
        ["a=0,1", "=1,2"],
        ["a=0,1", "b"],
    ] {
        let options = ["--vary", inputs[0], "--vary", inputs[1]];
        let err = combinations(&dir, &options, &source, 2);
        assert_eq!(err["status"], "usage_error", "{inputs:?}");
        fs::write(
            dir.path().join("bad.json"),
            json!({"kind":"combinations","vary":inputs,"command":["python3","-c",source]})
                .to_string(),
        )
        .unwrap();
        let err = run(&dir, &["run", "bad.json"], 1);
        assert_eq!(err["status"], "inconclusive", "{inputs:?}");
    }
    combinations(&dir, &["--vary", "a=0,1"], &source, 2);
    // 2^64 combinations do not fit in the reported total.
    let many: Vec<String> = (0..64).map(|n| format!("--vary=i{n}=0,1")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    combinations(&dir, &many, &source, 2);
    combinations(&dir, &many[1..], &source, 0);
    assert_eq!(run(&dir, &[], 0)["savedCasesHere"], 0);
}

// cargo test --locked isolate
#[test]
fn isolate_saves_each_witness_and_rechecks_the_whole_recipe() {
    let dir = tempdir().unwrap();
    let program = dir.path().join("probe.py");
    fs::write(&program, rule("'b' in i or 'd' in i")).unwrap();
    let result = run(
        &dir,
        &[
            "check", "isolate", "--units", "a,b,c,d", "--", "python3", "-u", "probe.py",
        ],
        1,
    );
    assert_eq!(result["status"], "failed");
    assert_eq!(result["scope"], "pooled");
    assert_eq!(result["isolated"][0]["unit"], "b");
    assert_eq!(result["isolated"][1]["unit"], "d");
    assert_eq!(result["unresolved"], json!([]));
    let requests = fs::read_to_string(dir.path().join("requests")).unwrap();
    assert_eq!(result["requests"], requests.lines().count());
    for item in result["isolated"].as_array().unwrap() {
        let id = item["id"].as_str().unwrap();
        let saved = run(&dir, &["inspect", id, "--full"], 0);
        assert_eq!(saved["scope"], "singleton");
        assert_eq!(saved["input"], json!([item["unit"]]));
        assert_eq!(
            saved["record"]["recipe"]["units"],
            json!(["a", "b", "c", "d"])
        );
    }
    let id = result["isolated"][0]["id"].as_str().unwrap();
    fs::write(&program, rule("'d' in i")).unwrap();
    assert_eq!(run(&dir, &["replay", id], 0)["scope"], "replay");
    let recheck = run(&dir, &["recheck", id], 1);
    assert_eq!(recheck["recheckOf"], id);
    assert_eq!(recheck["failures"], 1);
    assert_eq!(recheck["isolated"][0]["unit"], "d");
    fs::write(&program, rule("False")).unwrap();
    let passed = run(&dir, &["recheck", id], 0);
    assert_eq!(passed["probes"], 1);
    assert_eq!(passed["passingPools"], json!([["a", "b", "c", "d"]]));
}

#[test]
fn isolate_budget_never_labels_an_untested_unit() {
    let dir = tempdir().unwrap();
    let check = |broken: &str| {
        run(
            &dir,
            &[
                "check",
                "isolate",
                "--units",
                "a,b",
                "--probes",
                "2",
                "--",
                "python3",
                "-u",
                "-c",
                &rule(broken),
            ],
            1,
        )
    };
    let unknown = check("'b' in i");
    assert_eq!(unknown["status"], "inconclusive");
    assert_eq!(unknown["passingPools"], json!([["a"]]));
    assert_eq!(unknown["unresolved"], json!(["b"]));
    assert_eq!(unknown["isolated"], json!([]));
    assert_eq!(unknown["probes"], 2);
    let partial = check("'a' in i");
    assert_eq!(partial["status"], "failed");
    assert_eq!(partial["scope"], "partial");
    assert_eq!(partial["isolated"][0]["unit"], "a");
    assert_eq!(partial["unresolved"], json!(["b"]));
}

#[test]
fn isolate_rejects_interactions_bad_controls_and_duplicate_names() {
    let dir = tempdir().unwrap();
    for broken in ["len(i)==2", "not i"] {
        let result = run(
            &dir,
            &[
                "check",
                "isolate",
                "--units",
                "a,b",
                "--",
                "python3",
                "-u",
                "-c",
                &rule(broken),
            ],
            1,
        );
        assert_eq!(result["status"], "inconclusive");
    }
    let invalid = run(
        &dir,
        &["check", "isolate", "--units", "a,a", "--", "unused"],
        2,
    );
    assert_eq!(invalid["status"], "usage_error");
    assert_eq!(run(&dir, &[], 0)["savedCasesHere"], 0);
}
