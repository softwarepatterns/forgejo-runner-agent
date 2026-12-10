//! `forgejo-runner-agent` — CLI entry point.
//!
//! # Purpose
//!
//! Parse the operator's command line for `forgejo-runner-agent` and dispatch to
//! the selected mode. This file owns the clap surface and the process exit
//! status; it does not poll Forgejo or run jobs.
//!
//! # Design
//!
//! A single clap `derive` parser defines one root command with a global
//! `--config <PATH>` option and six subcommands: `one-job` (the default when no
//! subcommand is given), `continuous`, `bind`, `clear`, `status`, and
//! `reveal-token`. Every mode is a stub for now: it writes one line to stderr
//! and exits 1 until the runner protocol and job execution are implemented.
//!
//! # Requirements
//!
//! - The binary MUST be named `forgejo-runner-agent`.
//! - Invoking the binary with no subcommand MUST behave as `one-job`.
//! - `--help` / `-h` and `--version` / `-V` MUST exit 0.
//! - Each stub command MUST print
//!   `forgejo-runner-agent: not implemented: <subcommand>` to stderr and
//!   exit 1.
//!
//! # Examples
//!
//! ```text
//! cargo run -p forgejo-runner-agent -- --help
//! cargo run -p forgejo-runner-agent -- one-job --wait --wait-timeout 30m
//! cargo run -p forgejo-runner-agent -- continuous
//! ```

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "forgejo-runner-agent",
    version,
    about = "Forgejo Actions runner agent: poll and run jobs on a trusted host (stubs only)."
)]
struct Cli {
    /// Path to the install configuration file.
    #[arg(short = 'c', long = "config", value_name = "PATH")]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run at most one job, then exit (default when no subcommand is given).
    OneJob {
        /// Wait until a task is assigned instead of exiting when none is available.
        #[arg(short = 'w', long = "wait")]
        wait: bool,

        /// Maximum time to wait for a task (e.g. "30m"); accepted as text, not yet parsed.
        #[arg(long = "wait-timeout", value_name = "DURATION")]
        wait_timeout: Option<String>,
    },
    /// Poll and run jobs until a shutdown signal is received.
    Continuous,
    /// Bind the registration credential for the configured server.
    Bind,
    /// Clear the stored registration credential for the configured server.
    Clear,
    /// Report server, store kind, and whether a credential is present.
    Status,
    /// Reveal the stored registration token to stdout (explicit reveal only).
    RevealToken,
}

fn main() {
    let cli = Cli::parse();
    // --config is accepted and stored for later use; configuration is not read yet.
    let _config = cli.config;

    let command = cli.command.unwrap_or(Commands::OneJob {
        wait: false,
        wait_timeout: None,
    });

    let name = match &command {
        Commands::OneJob { .. } => "one-job",
        Commands::Continuous => "continuous",
        Commands::Bind => "bind",
        Commands::Clear => "clear",
        Commands::Status => "status",
        Commands::RevealToken => "reveal-token",
    };

    eprintln!("forgejo-runner-agent: not implemented: {name}");
    std::process::exit(1);
}
