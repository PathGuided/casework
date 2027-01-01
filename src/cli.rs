use clap::{CommandFactory, Parser, Subcommand, error::ErrorKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, path::PathBuf, str::FromStr};

#[derive(Parser)]
#[command(
    version,
    about = "Find and replay counterexamples to a program's contract",
    after_help = "Run 'casework' for examples. Each check takes a target command after --."
)]
pub struct Cli {
    /// Emit a single JSON object instead of compact TOON
    #[arg(long, global = true)]
    pub json: bool,
    /// Show the full finding, changed row list, column values or groups
    #[arg(long, global = true)]
    pub full: bool,
    /// Wall time for all target executions including confirmation
    #[arg(long, global=true, default_value_t=10000, value_parser=clap::value_parser!(u64).range(1..=300000))]
    pub timeout_ms: u64,
    #[command(subcommand)]
    pub action: Option<Action>,
}

impl Cli {
    /// Reject invalid check options before starting an adapter.
    pub fn validated(self) -> Result<Self, clap::Error> {
        if let Some(Action::Check {
            recipe: Recipe::Combinations { vary, .. },
        }) = &self.action
        {
            combinations(vary).map_err(|e| Self::command().error(ErrorKind::ValueValidation, e))?;
        }
        if let Some(Action::Check {
            recipe: Recipe::Isolate { units, probes, .. },
        }) = &self.action
        {
            crate::isolate::validate(units, *probes)
                .map_err(|e| Self::command().error(ErrorKind::ValueValidation, e))?;
        }
        Ok(self)
    }
}

#[derive(Subcommand)]
pub enum Action {
    /// Run a built-in check. Use a subcommand's --help for examples.
    Check {
        #[command(subcommand)]
        recipe: Recipe,
    },
    /// Measure command latency percentiles (p50/p95/p99) against explicit budgets and an optional baseline
    #[command(
        after_help = "Example: casework latency --samples 20 --warmup 2 --p95-ms 150 -- node bench.mjs"
    )]
    Latency {
        /// Measured iterations (1–1000)
        #[arg(long, default_value_t = 10)]
        samples: usize,
        /// Unmeasured warmup runs (0–100)
        #[arg(long, default_value_t = 1)]
        warmup: usize,
        /// Expected process exit code for every run
        #[arg(long, default_value_t = 0)]
        expect_exit: u8,
        /// Maximum allowed p50 latency in milliseconds
        #[arg(long)]
        p50_ms: Option<f64>,
        /// Maximum allowed p95 latency in milliseconds
        #[arg(long)]
        p95_ms: Option<f64>,
        /// Maximum allowed p99 latency in milliseconds
        #[arg(long)]
        p99_ms: Option<f64>,
        /// Maximum allowed worst-case sample latency in milliseconds
        #[arg(long)]
        max_ms: Option<f64>,
        /// Optional prior `casework latency --json` file to compute regression deltas against
        #[arg(long)]
        baseline: Option<PathBuf>,
        /// Executable and arguments passed directly, without a shell
        #[arg(last = true, required = true, num_args = 1..)]
        command: Vec<String>,
    },
    /// Scan source files for hardcoded secrets, disabled TLS verification, and risky sinks
    #[command(
        after_help = "Example: casework security --root . --fail-on high --json"
    )]
    Security {
        /// Root directory to scan (defaults to current working directory)
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Optional explicit file list (relative to --root or absolute)
        #[arg(long, value_delimiter = ',')]
        files: Vec<PathBuf>,
        /// Minimum severity that fails the check (critical, high, medium, low)
        #[arg(long, default_value = "high")]
        fail_on: String,
        /// Rule IDs to ignore explicitly (comma-separated)
        #[arg(long, value_delimiter = ',')]
        ignore_rule: Vec<String>,
    },
    /// Preview a batch edit on a JSON array of flat string records
    #[command(
        after_help = r#"A plan sets one field on the union of matching clauses. Example
{"select":[{"where":{"env":["test"]},"except":{"ring":["gold"]}}],"field":"url","from":{"row":1,"field":"url"}}
Use "value":"text" instead of "from" for a literal. Rows start at 1.
Inspect with --full. To write a new file repeat with --snapshot TOKEN --output NEW."#
    )]
    Edit {
        /// JSON array with consistent columns
        file: PathBuf,
        /// JSON selection and replacement
        #[arg(long)]
        plan: PathBuf,
        /// Create this new file without replacing existing data
        #[arg(long, requires = "snapshot")]
        output: Option<PathBuf>,
        /// Inventory and plan token from preview
        #[arg(long, requires = "output")]
        snapshot: Option<String>,
    },
    /// List inventory columns and distinct values before choosing a selector
    Columns { file: PathBuf },
    /// Count identical records in a JSON array of flat string records
    Group { file: PathBuf },
    /// Execute a trusted JSON recipe in the current working directory
    Run { file: PathBuf },
    /// Rerun a saved counterexample against the current code
    Replay { id: String },
    /// Rerun the trusted saved recipe with its original case budget and seed
    Recheck { id: String },
    /// Show a saved counterexample without running its command
    Inspect { id: String },
}

fn success() -> u8 {
    0
}
fn failure() -> u8 {
    1
}
fn probe_count() -> usize {
    64
}
fn count() -> u32 {
    100
}
fn seed() -> u64 {
    1
}

/// One named input and its values, written as NAME=CONTROL,VALUE...
/// Recipes use the same text as --vary.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Vary {
    pub name: String,
    pub values: Vec<Value>,
}

/// Show a value as it is written in --vary
pub fn plain(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

impl FromStr for Vary {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (name, list) = text
            .split_once('=')
            .ok_or("use NAME=CONTROL,VALUE such as rows=0,1,100")?;
        for part in std::iter::once(name).chain(list.split(',')) {
            if part.is_empty() || part != part.trim() {
                return Err(format!(
                    "remove empty text and surrounding spaces from the name and values in {text:?}"
                ));
            }
        }
        let mut values = Vec::new();
        let mut seen = HashSet::new();
        for part in list.split(',') {
            if !seen.insert(part) {
                return Err(format!("input {name} repeats the value {part}"));
            }
            // Text such as 007 or +1 stays a string so no characters are lost.
            let value = match part.parse::<i64>() {
                Ok(n) if n.to_string() == part => Value::from(n),
                _ => Value::from(part),
            };
            values.push(value);
        }
        if values.len() < 2 {
            return Err(format!(
                "input {name} needs its control value and at least one other value"
            ));
        }
        Ok(Self {
            name: name.to_owned(),
            values,
        })
    }
}

impl TryFrom<String> for Vary {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<Vary> for String {
    fn from(vary: Vary) -> Self {
        let values: Vec<_> = vary.values.iter().map(plain).collect();
        format!("{}={}", vary.name, values.join(","))
    }
}

/// Count every combination, including the control, after checking the inputs.
pub fn combinations(vary: &[Vary]) -> Result<u64, String> {
    if vary.len() < 2 {
        return Err("vary at least two inputs, repeat --vary for each one".into());
    }
    let mut total = 1u64;
    for (i, input) in vary.iter().enumerate() {
        if vary[..i].iter().any(|v| v.name == input.name) {
            return Err(format!(
                "input {} appears twice, list all its values in one --vary",
                input.name
            ));
        }
        total = total
            .checked_mul(input.values.len() as u64)
            .ok_or("too many combinations to count, vary fewer inputs or values")?;
    }
    Ok(total)
}

#[derive(Clone, Debug, Serialize, Deserialize, Subcommand)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Recipe {
    /// Check an empty and an absent directory in disposable fixture copies
    #[command(
        after_help = "Example: casework check optional-dir --fixture sample --path attachments -- importer {fixture}\nUse an empty or absent directory. Both variants must have the expected exit code."
    )]
    OptionalDir {
        /// Source directory to copy. Only regular files and directories are accepted.
        #[arg(long)]
        fixture: PathBuf,
        /// Optional directory relative to the fixture root
        #[arg(long)]
        path: PathBuf,
        #[arg(long, default_value_t = 0)]
        #[serde(default = "success")]
        expect_exit: u8,
        /// Executable and arguments passed directly, without a shell
        #[arg(last=true, required=true, num_args=1..)]
        command: Vec<String>,
    },
    /// Check an inclusive maximum at limit - 1, limit and limit + 1
    #[command(
        after_help = "Example: casework check boundary --limit 10 --over-exit 1 -- parser --count {value}\nThe first value must be valid. Enter the expected exit code above the limit."
    )]
    Boundary {
        #[arg(long, allow_negative_numbers = true)]
        limit: i32,
        #[arg(long, default_value_t = 0)]
        #[serde(default = "success")]
        expect_exit: u8,
        #[arg(long, default_value_t = 1)]
        #[serde(default = "failure")]
        over_exit: u8,
        /// Executable and arguments passed directly, without a shell
        #[arg(last=true, required=true, num_args=1..)]
        command: Vec<String>,
    },
    /// Explore a range using a persistent JSON Lines adapter and reduce a failure
    #[command(
        after_help = "Example: casework check integers --min 0 --max 500 -- node adapter.mjs\nFor each line {\"id\":1,\"input\":0}, return {\"id\":1,\"ok\":true} or {\"id\":1,\"ok\":false,\"reason\":\"...\"}. Flush each line. The minimum must pass as a control."
    )]
    Integers {
        #[arg(long, allow_negative_numbers = true)]
        min: i32,
        #[arg(long, allow_negative_numbers = true)]
        max: i32,
        /// Seeded samples in addition to the endpoints
        #[arg(long, default_value_t = 100)]
        #[serde(default = "count")]
        cases: u32,
        #[arg(long, default_value_t = 1)]
        #[serde(default = "seed")]
        seed: u64,
        /// Executable and arguments passed directly, without a shell
        #[arg(last=true, required=true, num_args=1..)]
        command: Vec<String>,
    },
    /// Isolate independent failures by testing groups of named units
    #[command(
        after_help = r#"Example: casework check isolate --units parse,sort,export -- node adapter.mjs
Use only when a group fails exactly when at least one member fails alone.
For each JSON line {"id":1,"input":["parse","sort"]}, flush {"id":1,"ok":true}
or {"id":1,"ok":false,"reason":"..."}. The empty array must pass.
Check unresolved before editing. Replay each isolated ID after a fix."#
    )]
    Isolate {
        /// 1–128 unique comma-separated names in a stable order
        #[arg(long, value_delimiter = ',', required = true)]
        units: Vec<String>,
        /// Search requests (1–10000), excluding control and fresh confirmations
        #[arg(long, default_value_t = probe_count())]
        #[serde(default = "probe_count")]
        probes: usize,
        /// Executable and arguments passed directly, without a shell
        #[arg(last=true, required=true, num_args=1..)]
        command: Vec<String>,
    },
    /// Vary several named inputs together and find which ones a failure needs
    #[command(
        after_help = "Example: casework check combinations --vary valid=0,99,100 --vary invalid=0,1 -- node adapter.mjs\nThe first value of each input forms the control, which must pass. Plain integers are sent as JSON numbers and other values as strings.\nFor each line {\"id\":1,\"input\":{\"valid\":0,\"invalid\":0}}, return {\"id\":1,\"ok\":true} or {\"id\":1,\"ok\":false,\"reason\":\"...\"}. Flush each line."
    )]
    Combinations {
        /// Input name, its control value, then other values. Repeat for each input
        #[arg(long, required = true, value_name = "NAME=CONTROL,VALUE...")]
        vary: Vec<Vary>,
        /// Maximum search cases after the control. Reduction and confirmation can add requests
        #[arg(long, default_value_t = 100)]
        #[serde(default = "count")]
        cases: u32,
        /// Selects the sample when there are more combinations than cases
        #[arg(long, default_value_t = 1)]
        #[serde(default = "seed")]
        seed: u64,
        /// Executable and arguments passed directly, without a shell
        #[arg(last=true, required=true, num_args=1..)]
        command: Vec<String>,
    },
}

impl Recipe {
    pub fn name(&self) -> &'static str {
        match self {
            Self::OptionalDir { .. } => "optional-dir",
            Self::Boundary { .. } => "boundary",
            Self::Integers { .. } => "integers",
            Self::Isolate { .. } => "isolate",
            Self::Combinations { .. } => "combinations",
        }
    }
    pub fn command(&self) -> &[String] {
        match self {
            Self::OptionalDir { command, .. }
            | Self::Boundary { command, .. }
            | Self::Integers { command, .. }
            | Self::Isolate { command, .. }
            | Self::Combinations { command, .. } => command,
        }
    }
}
