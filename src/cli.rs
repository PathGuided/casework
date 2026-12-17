use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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
    /// Include the entire stored diagnostic and command
    #[arg(long, global = true)]
    pub full: bool,
    /// Wall time for all target executions including confirmation
    #[arg(long, global=true, default_value_t=10000, value_parser=clap::value_parser!(u64).range(1..=300000))]
    pub timeout_ms: u64,
    #[command(subcommand)]
    pub action: Option<Action>,
}

#[derive(Subcommand)]
pub enum Action {
    /// Run a built-in check. Use a subcommand's --help for examples.
    Check {
        #[command(subcommand)]
        recipe: Recipe,
    },
    /// Execute a trusted JSON recipe in the current working directory
    Run { file: PathBuf },
    /// Rerun a saved counterexample against the current code
    Replay { id: String },
    /// Show a saved counterexample without running its command
    Inspect { id: String },
}

fn success() -> u8 {
    0
}
fn failure() -> u8 {
    1
}
fn count() -> u32 {
    100
}
fn seed() -> u64 {
    1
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
}

impl Recipe {
    pub fn name(&self) -> &'static str {
        match self {
            Self::OptionalDir { .. } => "optional-dir",
            Self::Boundary { .. } => "boundary",
            Self::Integers { .. } => "integers",
        }
    }
    pub fn command(&self) -> &[String] {
        match self {
            Self::OptionalDir { command, .. }
            | Self::Boundary { command, .. }
            | Self::Integers { command, .. } => command,
        }
    }
}
