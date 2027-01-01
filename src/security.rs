use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "_build",
    "deps",
    "dist",
    "build",
    ".elixir_ls",
    ".next",
    "__pycache__",
    ".venv",
    "venv",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Low = 1,
    Medium = 2,
    High = 3,
    Critical = 4,
}

impl Severity {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" => Ok(Self::Low),
            "medium" | "med" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "critical" | "crit" => Ok(Self::Critical),
            other => bail!("invalid severity {other:?}, expected critical, high, medium, or low"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }
}

pub struct SecurityConfig<'a> {
    pub root: &'a Path,
    pub files: &'a [PathBuf],
    pub fail_on: Severity,
    pub ignore_rules: &'a [String],
    pub full: bool,
}

struct Finding {
    id: String,
    severity: Severity,
    rule: &'static str,
    file: String,
    line: usize,
    summary: &'static str,
    excerpt: String,
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn has_prefix_with_len(line: &str, prefix: &str, min_tail: usize, pred: fn(u8) -> bool) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut start = 0;
    while let Some(pos) = line[start..].find(prefix) {
        let abs = start + pos;
        let tail_start = abs + prefix.len();
        let tail_len = bytes[tail_start..].iter().take_while(|&&b| pred(b)).count();
        if tail_len >= min_tail {
            return Some(abs);
        }
        start = tail_start;
    }
    None
}

fn redact_excerpt(line: &str, is_secret: bool) -> String {
    let trimmed = line.trim();
    if !is_secret {
        let mut s: String = trimmed.chars().take(140).collect();
        if trimmed.len() > s.len() {
            s.push('…');
        }
        return s;
    }
    // Redact secret-like literals while keeping surrounding context readable.
    let mut out = String::new();
    for token in trimmed.split_whitespace() {
        let sensitive = token.contains("AKIA")
            || token.contains("sk_live_")
            || token.contains("rk_live_")
            || token.contains("ghp_")
            || token.contains("github_pat_")
            || token.contains("xoxb-")
            || token.contains("xoxp-")
            || token.contains("PRIVATE");
        if sensitive {
            out.push_str("[REDACTED]");
        } else {
            out.push_str(token);
        }
        out.push(' ');
    }
    out.trim().chars().take(120).collect()
}

fn is_ignored_inline(line: &str, rule: &str) -> bool {
    if let Some(pos) = line.find("casework-ignore:") {
        let rest = &line[pos + "casework-ignore:".len()..];
        return rest
            .split(|c: char| c == ',' || c.is_whitespace() || c == '*' || c == '/')
            .any(|tok| tok == rule || tok == "all");
    }
    false
}

fn check_line(
    line: &str,
    ignored_rules: &HashSet<&str>,
) -> (Vec<(&'static str, Severity, &'static str, bool)>, usize) {
    let mut hits = Vec::new();
    let mut ignored = 0usize;

    let mut maybe_push = |rule: &'static str, sev: Severity, summary: &'static str, secret: bool| {
        if ignored_rules.contains(rule) || is_ignored_inline(line, rule) {
            ignored += 1;
        } else {
            hits.push((rule, sev, summary, secret));
        }
    };

    if has_prefix_with_len(line, "AKIA", 16, |b| b.is_ascii_uppercase() || b.is_ascii_digit()).is_some() {
        maybe_push(
            "secret-aws-key",
            Severity::Critical,
            "Hardcoded AWS access key ID detected in source.",
            true,
        );
    }
    if has_prefix_with_len(line, "sk_live_", 16, is_token_char).is_some()
        || has_prefix_with_len(line, "rk_live_", 16, is_token_char).is_some()
    {
        maybe_push(
            "secret-stripe-live",
            Severity::Critical,
            "Hardcoded Stripe live API key detected in source.",
            true,
        );
    }
    if has_prefix_with_len(line, "ghp_", 20, is_token_char).is_some()
        || has_prefix_with_len(line, "github_pat_", 20, is_token_char).is_some()
    {
        maybe_push(
            "secret-github-token",
            Severity::Critical,
            "Hardcoded GitHub personal access token detected in source.",
            true,
        );
    }
    if has_prefix_with_len(line, "xoxb-", 16, is_token_char).is_some()
        || has_prefix_with_len(line, "xoxp-", 16, is_token_char).is_some()
    {
        maybe_push(
            "secret-slack-token",
            Severity::Critical,
            "Hardcoded Slack API token detected in source.",
            true,
        );
    }
    if line.contains("-----BEGIN ") && line.contains("PRIVATE KEY-----") {
        maybe_push(
            "secret-private-key",
            Severity::Critical,
            "Private key PEM block embedded directly in source.",
            true,
        );
    }

    if line.contains("NODE_TLS_REJECT_UNAUTHORIZED=0")
        || line.contains("NODE_TLS_REJECT_UNAUTHORIZED = \"0\"")
        || line.contains("NODE_TLS_REJECT_UNAUTHORIZED = '0'")
        || line.contains("rejectUnauthorized: false")
        || line.contains("InsecureSkipVerify: true")
        || line.contains("verify: :verify_none")
    {
        maybe_push(
            "tls-verify-disabled",
            Severity::High,
            "TLS certificate verification is explicitly disabled.",
            false,
        );
    }

    if line.contains("eval(") || line.contains("new Function(") || line.contains("Code.eval_string(") {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("//") && !trimmed.starts_with('#') && !trimmed.starts_with('*') {
            maybe_push(
                "unsafe-eval-sink",
                Severity::High,
                "Dynamic code evaluation sink detected; verify untrusted input cannot reach it.",
                false,
            );
        }
    }

    if line.contains("dangerouslySetInnerHTML")
        || line.contains("Phoenix.HTML.raw(")
        || line.contains(".innerHTML =")
    {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("//") && !trimmed.starts_with('#') && !trimmed.starts_with('*') {
            maybe_push(
                "unsafe-html-sink",
                Severity::Medium,
                "Raw HTML injection sink detected; confirm content is strictly sanitized.",
                false,
            );
        }
    }

    if line.contains("\"0.0.0.0\"") || line.contains("'0.0.0.0'") {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("//") && !trimmed.starts_with('#') {
            maybe_push(
                "insecure-bind-all",
                Severity::Low,
                "Service binds to 0.0.0.0 (all interfaces); confirm external exposure is intended.",
                false,
            );
        }
    }

    (hits, ignored)
}

fn collect_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let entries = fs::read_dir(root)
        .with_context(|| format!("cannot list directory {}", root.display()))?;
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    paths.sort();

    for path in paths {
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if SKIP_DIRS.contains(&name) {
                continue;
            }
            collect_files(&path, out)?;
        } else if meta.is_file() && meta.len() <= MAX_FILE_BYTES {
            out.push(path);
        }
    }
    Ok(())
}

pub fn run(cfg: SecurityConfig<'_>) -> Result<(u8, Value)> {
    let mut targets = Vec::new();
    if cfg.files.is_empty() {
        ensure!(
            cfg.root.is_dir(),
            "security scan root {} is not a directory",
            cfg.root.display()
        );
        collect_files(cfg.root, &mut targets)?;
    } else {
        for f in cfg.files {
            let full = if f.is_absolute() {
                f.clone()
            } else {
                cfg.root.join(f)
            };
            if full.is_file() {
                targets.push(full);
            }
        }
        targets.sort();
    }

    let ignored_rules: HashSet<&str> = cfg.ignore_rules.iter().map(String::as_str).collect();
    let mut findings = Vec::new();
    let mut ignored_count = 0usize;
    let mut files_scanned = 0usize;

    for file_path in &targets {
        let mut buf = Vec::new();
        let Ok(mut f) = fs::File::open(file_path) else {
            continue;
        };
        if f.by_ref().take(MAX_FILE_BYTES + 1).read_to_end(&mut buf).is_err() {
            continue;
        }
        if buf.len() as u64 > MAX_FILE_BYTES || buf.iter().take(4096).any(|&b| b == 0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&buf) else {
            continue;
        };
        files_scanned += 1;

        let display_path = file_path
            .strip_prefix(cfg.root)
            .unwrap_or(file_path)
            .to_string_lossy()
            .replace('\\', "/");

        for (idx, line) in text.lines().enumerate() {
            let (hits, ign) = check_line(line, &ignored_rules);
            ignored_count += ign;
            for (rule, severity, summary, is_secret) in hits {
                let id = format!("SEC-{:03}", findings.len() + 1);
                findings.push(Finding {
                    id,
                    severity,
                    rule,
                    file: display_path.clone(),
                    line: idx + 1,
                    summary,
                    excerpt: redact_excerpt(line, is_secret),
                });
            }
        }
    }

    let mut critical = 0usize;
    let mut high = 0usize;
    let mut medium = 0usize;
    let mut low = 0usize;
    let mut blocking = 0usize;

    for f in &findings {
        match f.severity {
            Severity::Critical => critical += 1,
            Severity::High => high += 1,
            Severity::Medium => medium += 1,
            Severity::Low => low += 1,
        }
        if f.severity >= cfg.fail_on {
            blocking += 1;
        }
    }

    let status = if blocking == 0 { "passed" } else { "failed" };
    let cap = if cfg.full { findings.len() } else { findings.len().min(25) };

    let finding_values: Vec<Value> = findings
        .iter()
        .take(cap)
        .map(|f| {
            json!({
                "id": f.id,
                "severity": f.severity.as_str(),
                "rule": f.rule,
                "file": f.file,
                "line": f.line,
                "location": format!("{}:{}", f.file, f.line),
                "summary": f.summary,
                "excerpt": f.excerpt
            })
        })
        .collect();

    let result = json!({
        "check": "security",
        "status": status,
        "scope": "complete",
        "failOn": cfg.fail_on.as_str(),
        "filesScanned": files_scanned,
        "ignoredCount": ignored_count,
        "blockingFindings": blocking,
        "counts": {
            "critical": critical,
            "high": high,
            "medium": medium,
            "low": low
        },
        "findings": finding_values
    });

    Ok((u8::from(status != "passed"), result))
}
