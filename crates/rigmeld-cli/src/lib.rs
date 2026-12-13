pub mod commands;
pub mod render;

use clap::{Parser, Subcommand, ValueEnum};
use miette::Result;
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum OutputFormat {
    Pretty,
    Compact,
    Json,
}

#[derive(Debug, Parser)]
#[command(
    name = "rigmeld",
    version,
    about = "Brownfield-aware cross-platform development environment orchestrator"
)]
pub struct Cli {
    /// Output format (pretty, compact, json)
    #[arg(long, short = 'o', global = true, value_enum, default_value_t = OutputFormat::Pretty)]
    pub output: OutputFormat,

    /// Enable verbose diagnostic logging
    #[arg(long, short = 'v', global = true)]
    pub verbose: bool,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, clap::Args, Clone, Default)]
pub struct ScopeArgs {
    /// Path to profile or manifest TOML file
    #[arg(long, short = 'c', env = "RIGMELD_CONFIG")]
    pub config: PathBuf,

    /// Filter to specific tool(s) (repeatable)
    #[arg(long = "tool", short = 't')]
    pub tools: Vec<String>,

    /// Filter to specific group(s) (repeatable)
    #[arg(long = "group", short = 'g')]
    pub groups: Vec<String>,

    /// Filter to specific manager(s) (repeatable)
    #[arg(long = "manager", short = 'm')]
    pub managers: Vec<String>,

    /// Skip steps that require elevated privileges (No-Admin-First mode)
    #[arg(long)]
    pub user_only: bool,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Discover installed managers, tools, provenance, and PATH shadows on this machine
    Inspect {
        /// Optional path to write the raw MachineSnapshot JSON
        #[arg(long)]
        snapshot_out: Option<PathBuf>,
    },

    /// Compare desired configuration against live machine state
    Status {
        #[command(flatten)]
        scope: ScopeArgs,
    },

    /// Compile and preview the Execution DAG without making changes
    Plan {
        #[command(flatten)]
        scope: ScopeArgs,
    },

    /// Reconcile the machine toward desired state (preview, confirm, execute, verify, record ledger)
    Apply {
        #[command(flatten)]
        scope: ScopeArgs,

        /// Preview and simulate execution without mutating the machine
        #[arg(long)]
        dry_run: bool,

        /// Skip interactive confirmation prompt
        #[arg(long, short = 'y')]
        yes: bool,
    },

    /// Migrate a specific tool to a target package manager
    Migrate {
        /// Canonical tool ID to migrate (e.g. ripgrep)
        tool: String,

        /// Target manager ID (e.g. scoop, mise, uv, pacman)
        #[arg(long = "to")]
        to_manager: String,

        /// Optional config file (if omitted, uses ad-hoc single-tool migration)
        #[arg(long, short = 'c', env = "RIGMELD_CONFIG")]
        config: Option<PathBuf>,

        /// Allow elevated operations during migration
        #[arg(long)]
        allow_elevation: bool,

        /// Preview migration steps without executing
        #[arg(long)]
        dry_run: bool,

        /// Skip confirmation prompt
        #[arg(long, short = 'y')]
        yes: bool,
    },

    /// Generate or write a brownfield policy entry (adopt, pin, ignore) for a discovered tool
    Adopt {
        /// Canonical tool ID to adopt/pin/ignore
        tool: String,

        /// Policy to assign (adopt, pin, ignore)
        #[arg(long, default_value = "adopt")]
        policy: String,

        /// Optional manifest file to append the TOML block to (prints to stdout if omitted)
        #[arg(long)]
        write: Option<PathBuf>,
    },

    /// Diagnose provider health, privileges, PATH shadowing, and duplicates
    Doctor,

    /// Export JSON Schema for Rigmeld TOML manifests
    Schema,
}

pub async fn run() -> Result<()> {
    let cli = Cli::parse();

    let filter = if cli.verbose {
        EnvFilter::new("debug")
    } else {
        EnvFilter::new("warn")
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    commands::dispatch(cli).await
}
