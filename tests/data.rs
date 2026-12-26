use serde_json::{Value, json};
use std::{fs, process::Command};

fn run(dir: &tempfile::TempDir, args: &[&str], code: i32) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_casework"))
        .current_dir(dir)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn local_exclusion_can_be_overridden_and_source_is_original() {
    let dir = tempfile::tempdir().unwrap();
    let write =
        |file: &str, data: Value| fs::write(dir.path().join(file), data.to_string()).unwrap();
    let rows = json!([{"ring":"a","id":"1","val":"x"},{"ring":"b","id":"2","val":"y"},{"ring":"b","id":"3","val":"z"}]);
    write("rows", rows.clone());
    write(
        "plan",
        json!({"select":[{"where":{},"except":{"ring":["b"]}},{"where":{"id":["2"]}}],
        "field":"val","from":{"row":1,"field":"id"}}),
    );
    let preview = run(&dir, &["edit", "rows", "--plan", "plan"], 0);
    assert_eq!(preview["matched"], 2);
    assert_eq!(preview["rows"], json!([1, 2]));
    let args = [
        "edit",
        "rows",
        "--plan",
        "plan",
        "--snapshot",
        preview["snapshot"].as_str().unwrap(),
        "--output",
        "new",
    ];
    assert!(!dir.path().join("new").exists());
    run(&dir, &args, 0);
    run(&dir, &args, 2);
    let read = |file: &str| {
        serde_json::from_slice::<Value>(&fs::read(dir.path().join(file)).unwrap()).unwrap()
    };
    assert_eq!(read("rows"), rows);
    let mut expected = rows.clone();
    expected[0]["val"] = json!("1");
    expected[1]["val"] = json!("1");
    assert_eq!(read("new"), expected);
    let mut next = args;
    next[7] = "other";
    write("rows", json!([rows[0]]));
    run(&dir, &next, 2);
    write("rows", rows);
    write(
        "plan",
        json!({"select":[{"where":{}}],"field":"val","value":"x"}),
    );
    run(&dir, &next, 2);
    assert!(!dir.path().join("other").exists());
}

#[test]
fn refuses_ambiguous_or_unbounded_edits() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| fs::write(dir.path().join(name), text).unwrap();
    write("rows", r#"[{"x":"1"},{"x":"2"}]"#);
    let args = ["edit", "rows", "--plan", "plan"];
    for plan in [
        r#"{"select":[{"where":{},"except":null}],"field":"x","value":"a"}"#,
        r#"{"select":[{"where":{"x":["1"],"x":["2"]}}],"field":"x","value":"a"}"#,
        r#"{"select":[{"where":{}},{"where":{"typo":["x"]}}],"field":"x","value":"a"}"#,
        r#"{"select":[{"where":{}}],"field":"x","from":{"row":0,"field":"x"}}"#,
        r#"{"select":[{"where":{}}],"field":"x","from":{"row":1,"field":"x"},"value":"a"}"#,
    ] {
        write("plan", plan);
        run(&dir, &args, 2);
    }
    write(
        "plan",
        &json!({"select":[{"where":{}}],"field":"x","value":"a".repeat(140000)}).to_string(),
    );
    run(&dir, &args, 2);
    write(
        "plan",
        r#"{"select":[{"where":{"x":["other"]}}],"field":"x","value":"a"}"#,
    );
    assert_eq!(run(&dir, &args, 0)["matched"], 0);
    write("rows", r#"[{"x":"1","x":"2"}]"#);
    run(&dir, &args, 2);
}

// cargo test --test data edit_limits_the_final_inventory
#[test]
fn edit_limits_the_final_inventory() {
    let dir = tempfile::tempdir().unwrap();
    let rows = json!([{"x":""},{"x":"a".repeat(180_000)}]);
    let value = "b".repeat(100_000);
    let plan = json!({"select":[{"where":{}}],"field":"x","value":value});
    fs::write(dir.path().join("rows"), rows.to_string()).unwrap();
    fs::write(dir.path().join("plan"), plan.to_string()).unwrap();

    // The first replacement alone would exceed 256 KiB. The second shrinks the file.
    let preview = run(&dir, &["edit", "rows", "--plan", "plan"], 0);
    assert_eq!(preview["rows"], json!([1, 2]));
    run(
        &dir,
        &[
            "edit",
            "rows",
            "--plan",
            "plan",
            "--snapshot",
            preview["snapshot"].as_str().unwrap(),
            "--output",
            "new",
        ],
        0,
    );
    let exported: Value =
        serde_json::from_slice(&fs::read(dir.path().join("new")).unwrap()).unwrap();
    assert_eq!(exported, json!([{"x":value},{"x":value}]));
}

#[test]
fn grouping_counts_all_fields_independent_of_key_order_and_discloses_omissions() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("log"),r#"[{"a":"x","b":"e"},{"a":"y","b":"e"},{"b":"e","a":"x"},{"b":"3"},{"b":"4"},{"b":"5"},{"b":"6"}]"#).unwrap();
    let result = run(&dir, &["group", "log"], 0);
    assert_eq!(result["unique"], 6);
    assert_eq!(result["omitted"], 1);
    assert_eq!(
        result["groups"][0],
        json!({"row":{"a":"x","b":"e"},"count":2})
    );
    let full = run(&dir, &["group", "log", "--full"], 0);
    assert_eq!(full["groups"][5]["row"], json!({"b":"6"}));
    assert_eq!(full["omitted"], 0);
}

#[test]
fn columns_discloses_missing_values_and_rejects_inconsistent_schema() {
    let dir = tempfile::tempdir().unwrap();
    let mut rows: Vec<_> = (0..9)
        .map(|i| json!({"env":"test","id":i.to_string()}))
        .collect();
    rows.push(json!({"env":"test","id":"x".repeat(80)}));
    fs::write(dir.path().join("rows"), serde_json::to_vec(&rows).unwrap()).unwrap();
    let result = run(&dir, &["columns", "rows"], 0);
    assert_eq!(result["columns"][0]["values"], json!(["test"]));
    assert_eq!(result["columns"][1]["omitted"], 2);
    let full = run(&dir, &["columns", "rows", "--full"], 0);
    assert_eq!(full["columns"][1]["values"][9], "x".repeat(80));
    fs::write(dir.path().join("rows"), r#"[{"a":"1"},{"b":"2"}]"#).unwrap();
    run(&dir, &["columns", "rows"], 2);
}
