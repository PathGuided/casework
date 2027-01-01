use serde_json::Value;
use std::{fs, process::Command};

fn casework(args: &[&str]) -> (i32, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_casework"))
        .args(args)
        .output()
        .expect("run casework binary");
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let val: Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("invalid JSON output ({e}): {stdout}"));
    (code, val)
}

#[test]
fn latency_passes_within_budget_and_computes_baseline_deltas() {
    let tmp = tempfile::tempdir().unwrap();
    let baseline_path = tmp.path().join("baseline.json");
    fs::write(
        &baseline_path,
        r#"{"metrics":{"p50Ms":100.0,"p95Ms":200.0,"p99Ms":250.0}}"#,
    )
    .unwrap();

    let (code, out) = casework(&[
        "--json",
        "--full",
        "latency",
        "--samples",
        "5",
        "--warmup",
        "1",
        "--p95-ms",
        "5000",
        "--baseline",
        baseline_path.to_str().unwrap(),
        "--",
        "/usr/bin/true",
    ]);

    assert_eq!(code, 0, "output: {out}");
    assert_eq!(out["check"], "latency");
    assert_eq!(out["status"], "passed");
    assert_eq!(out["samples"], 5);
    assert_eq!(out["samplesMs"].as_array().unwrap().len(), 5);
    assert!(out["metrics"]["p95Ms"].as_f64().unwrap() >= 0.0);
    assert_eq!(out["baseline"]["p95Ms"], 200.0);
    assert!(out["deltas"]["p95Pct"].as_f64().is_some());
}

#[test]
fn latency_fails_closed_when_budget_is_exceeded() {
    let (code, out) = casework(&[
        "--json",
        "latency",
        "--samples",
        "3",
        "--warmup",
        "0",
        "--p95-ms",
        "0.001",
        "--",
        "/bin/sleep",
        "0.02",
    ]);

    assert_eq!(code, 1, "output: {out}");
    assert_eq!(out["status"], "failed");
    assert!(!out["breaches"].as_array().unwrap().is_empty());
    assert_eq!(out["breaches"][0]["metric"], "p95Ms");
    assert_eq!(out["budget"]["p95Ms"], 0.001);
    assert_eq!(out["breaches"][0]["budgetMs"], 0.001);
}

// cargo test --test evidence_checks security_redacts_shared_lines
#[test]
fn security_redacts_shared_lines_even_when_the_secret_is_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = format!("{}IOSFODNN7EXAMPLE", "AKIA");
    fs::write(
        tmp.path().join("mixed.js"),
        format!(
            "const a = ['{fake}', '0.0.0.0']; // casework-ignore: secret-aws-key\n\
             const b = '-----BEGIN {0}-----\\nFAKE_CONTENT\\n-----END {0}-----';\n",
            "PRIVATE KEY"
        ),
    )
    .unwrap();
    let (code, out) = casework(&["--json", "security", "--root", tmp.path().to_str().unwrap()]);
    assert_eq!(code, 1);
    assert_eq!(out["ignoredCount"], 1);
    assert_eq!(out["counts"]["low"], 1);
    assert_eq!(out["counts"]["critical"], 1);
    let receipt = out.to_string();
    assert!(!receipt.contains(&fake));
    assert!(!receipt.contains("FAKE_CONTENT"));
}

// cargo test --test evidence_checks security_rejects_partial_file_lists
#[test]
fn security_rejects_partial_file_lists() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("present.js"), "let x = 1;").unwrap();
    let (code, out) = casework(&[
        "--json",
        "security",
        "--root",
        tmp.path().to_str().unwrap(),
        "--files",
        "present.js,missing.js",
    ]);
    assert_eq!(code, 1);
    assert_eq!(out["status"], "inconclusive");
    assert!(out["error"].as_str().unwrap().contains("missing.js"));
}

#[test]
fn security_detects_secrets_redacts_them_and_honors_inline_ignore() {
    let tmp = tempfile::tempdir().unwrap();
    let bad_file = tmp.path().join("leaky.js");
    // Construct test tokens at runtime so repo scanners do not trip on test fixtures.
    let fake_aws = format!("{}IOSFODNN7EXAMPLE", "AKIA");
    let fake_stripe = format!("{}1234567890abcdef123456", "sk_live_");
    fs::write(
        &bad_file,
        format!(
            "const a = \"{fake_aws}\";\n\
             const b = \"{fake_stripe}\";\n\
             const c = eval(userInput);\n\
             const d = eval(safeExpr); // casework-ignore: unsafe-eval-sink\n\
             const host = \"0.0.0.0\";\n"
        ),
    )
    .unwrap();

    let (code, out) = casework(&[
        "--json",
        "security",
        "--root",
        tmp.path().to_str().unwrap(),
        "--fail-on",
        "high",
    ]);

    assert_eq!(code, 1, "output: {out}");
    assert_eq!(out["check"], "security");
    assert_eq!(out["status"], "failed");
    assert_eq!(out["counts"]["critical"], 2);
    assert_eq!(out["counts"]["high"], 1);
    assert_eq!(out["counts"]["low"], 1);
    assert_eq!(out["ignoredCount"], 1);

    let serialized = out.to_string();
    assert!(!serialized.contains(&fake_aws), "AWS key must be redacted");
    assert!(
        !serialized.contains(&fake_stripe),
        "Stripe key must be redacted"
    );
}

#[test]
fn security_passes_when_only_below_threshold_findings_exist() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("server.ex"), "bind = \"0.0.0.0\"\n").unwrap();

    let (code, out) = casework(&[
        "--json",
        "security",
        "--root",
        tmp.path().to_str().unwrap(),
        "--fail-on",
        "high",
    ]);

    assert_eq!(code, 0, "output: {out}");
    assert_eq!(out["status"], "passed");
    assert_eq!(out["counts"]["low"], 1);
    assert_eq!(out["blockingFindings"], 0);
}
