use crate::process::execute;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::Instant,
};

pub struct LatencyConfig<'a> {
    pub samples: usize,
    pub warmup: usize,
    pub expect_exit: u8,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub max_ms: Option<f64>,
    pub baseline: Option<&'a Path>,
    pub command: &'a [String],
    pub full: bool,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((p / 100.0) * (sorted.len() as f64)).ceil() as usize;
    let clamped = idx.saturating_sub(1).min(sorted.len() - 1);
    sorted[clamped]
}

fn delta_pct(current: f64, base: f64) -> Option<f64> {
    if base <= 0.0 {
        None
    } else {
        Some(round2(((current - base) / base) * 100.0))
    }
}

fn load_baseline(path: &Path) -> Result<(Option<f64>, Option<f64>, Option<f64>)> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("cannot read baseline file {}", path.display()))?;
    let val: Value = serde_json::from_str(&text)
        .with_context(|| format!("baseline file {} is not valid JSON", path.display()))?;
    let metrics = val.get("metrics").unwrap_or(&val);
    Ok((
        metrics.get("p50Ms").and_then(Value::as_f64),
        metrics.get("p95Ms").and_then(Value::as_f64),
        metrics.get("p99Ms").and_then(Value::as_f64),
    ))
}

pub fn run(cfg: LatencyConfig<'_>, deadline: Instant) -> Result<(u8, Value)> {
    ensure!(
        (1..=1000).contains(&cfg.samples),
        "samples must be between 1 and 1000"
    );
    ensure!(cfg.warmup <= 100, "warmup must be at most 100");
    ensure!(!cfg.command.is_empty(), "provide a command after --");

    for (label, val) in [
        ("--p50-ms", cfg.p50_ms),
        ("--p95-ms", cfg.p95_ms),
        ("--p99-ms", cfg.p99_ms),
        ("--max-ms", cfg.max_ms),
    ] {
        if let Some(ms) = val {
            ensure!(ms.is_finite() && ms > 0.0, "{label} must be a positive number");
        }
    }

    for i in 0..cfg.warmup {
        let (code, diag) = execute(cfg.command, deadline)?;
        ensure!(
            code == cfg.expect_exit,
            "warmup run {} exited with {} (expected {}): {}",
            i + 1,
            code,
            cfg.expect_exit,
            diag.chars().take(240).collect::<String>()
        );
    }

    let mut samples_ms = Vec::with_capacity(cfg.samples);
    let mut exit_failures = 0usize;
    let mut first_failure_diag: Option<String> = None;

    for _ in 0..cfg.samples {
        let start = Instant::now();
        let (code, diag) = execute(cfg.command, deadline)?;
        let elapsed_ms = round2(start.elapsed().as_secs_f64() * 1000.0);
        samples_ms.push(elapsed_ms);
        if code != cfg.expect_exit {
            exit_failures += 1;
            if first_failure_diag.is_none() {
                first_failure_diag = Some(format!(
                    "expected exit {}, got {}: {}",
                    cfg.expect_exit,
                    code,
                    diag.chars().take(240).collect::<String>()
                ));
            }
        }
    }

    let mut sorted = samples_ms.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));

    let min_ms = round2(*sorted.first().unwrap_or(&0.0));
    let max_ms = round2(*sorted.last().unwrap_or(&0.0));
    let mean_ms = round2(sorted.iter().sum::<f64>() / (sorted.len() as f64));
    let p50_ms = round2(percentile(&sorted, 50.0));
    let p95_ms = round2(percentile(&sorted, 95.0));
    let p99_ms = round2(percentile(&sorted, 99.0));

    let mut breaches = Vec::new();
    if exit_failures > 0 {
        breaches.push(json!({
            "metric": "exit_code",
            "expected": cfg.expect_exit,
            "failures": exit_failures,
            "diagnostic": first_failure_diag.unwrap_or_default()
        }));
    }
    for (metric, observed, limit) in [
        ("p50Ms", p50_ms, cfg.p50_ms),
        ("p95Ms", p95_ms, cfg.p95_ms),
        ("p99Ms", p99_ms, cfg.p99_ms),
        ("maxMs", max_ms, cfg.max_ms),
    ] {
        if let Some(budget) = limit
            && observed > budget
        {
            breaches.push(json!({
                "metric": metric,
                "observedMs": observed,
                "budgetMs": round2(budget)
            }));
        }
    }

    let status = if breaches.is_empty() { "passed" } else { "failed" };

    let mut budget_obj = serde_json::Map::new();
    if let Some(v) = cfg.p50_ms {
        budget_obj.insert("p50Ms".into(), json!(round2(v)));
    }
    if let Some(v) = cfg.p95_ms {
        budget_obj.insert("p95Ms".into(), json!(round2(v)));
    }
    if let Some(v) = cfg.p99_ms {
        budget_obj.insert("p99Ms".into(), json!(round2(v)));
    }
    if let Some(v) = cfg.max_ms {
        budget_obj.insert("maxMs".into(), json!(round2(v)));
    }

    let mut result = json!({
        "check": "latency",
        "status": status,
        "scope": "sampled",
        "samples": cfg.samples,
        "warmup": cfg.warmup,
        "exitFailures": exit_failures,
        "metrics": {
            "minMs": min_ms,
            "meanMs": mean_ms,
            "p50Ms": p50_ms,
            "p95Ms": p95_ms,
            "p99Ms": p99_ms,
            "maxMs": max_ms
        },
        "budget": Value::Object(budget_obj),
        "breaches": breaches
    });

    if let Some(path) = cfg.baseline {
        let (b50, b95, b99) = load_baseline(path)?;
        let mut baseline_obj = serde_json::Map::new();
        let mut deltas_obj = serde_json::Map::new();
        if let Some(v) = b50 {
            baseline_obj.insert("p50Ms".into(), json!(round2(v)));
            if let Some(d) = delta_pct(p50_ms, v) {
                deltas_obj.insert("p50Pct".into(), json!(d));
            }
        }
        if let Some(v) = b95 {
            baseline_obj.insert("p95Ms".into(), json!(round2(v)));
            if let Some(d) = delta_pct(p95_ms, v) {
                deltas_obj.insert("p95Pct".into(), json!(d));
            }
        }
        if let Some(v) = b99 {
            baseline_obj.insert("p99Ms".into(), json!(round2(v)));
            if let Some(d) = delta_pct(p99_ms, v) {
                deltas_obj.insert("p99Pct".into(), json!(d));
            }
        }
        result["baseline"] = Value::Object(baseline_obj);
        result["deltas"] = Value::Object(deltas_obj);
    }

    if cfg.full {
        result["samplesMs"] = json!(samples_ms);
    }

    Ok((u8::from(status != "passed"), result))
}
