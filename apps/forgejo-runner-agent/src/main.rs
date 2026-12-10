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
//! `reveal-token`. `bind`, `clear`, `status`, and `reveal-token` operate on the
//! registration credential store and are implemented; `one-job` and
//! `continuous` are stubs that exit 1 until job execution is implemented.
//!
//! Exit codes are 0 (success), 1 (generic failure / not implemented), and 2
//! (usage, missing or invalid config, or `keychain` requested while
//! unimplemented). Only `reveal-token` writes the token to stdout, and then
//! nothing else.
//!
//! # Requirements
//!
//! - The binary MUST be named `forgejo-runner-agent`.
//! - Invoking the binary with no subcommand MUST behave as `one-job`.
//! - `--help` / `-h` and `--version` / `-V` MUST exit 0.
//! - `--config` MUST be required for `bind`, `clear`, `status`, and
//!   `reveal-token`; when missing, the command MUST exit 2 with a message that
//!   `--config` is required.
//! - `bind` MUST take `--server`, `--uuid`, and `--token` as flags, with
//!   optional `--store file|keychain` defaulting to `file`.
//! - `clear`, `status`, and `reveal-token` MUST take the server from the
//!   config file's `server` field.
//! - The token MUST never be printed except by `reveal-token` (token bytes plus
//!   a newline, nothing else on stdout).
//! - `one-job` and `continuous` MUST print
//!   `forgejo-runner-agent: not implemented: <subcommand>` to stderr and exit 1.
//!
//! # Examples
//!
//! ```text
//! cargo run -p forgejo-runner-agent -- -c config.toml bind \
//!   --server https://forgejo.example.com --uuid <UUID> --token <TOKEN>
//! cargo run -p forgejo-runner-agent -- -c config.toml status
//! cargo run -p forgejo-runner-agent -- -c config.toml reveal-token
//! cargo run -p forgejo-runner-agent -- -c config.toml clear
//! ```

mod config;
mod credential;
mod store;

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};

use crate::config::Config;
use crate::credential::RegistrationCredential;
use crate::store::{FileStore, RegistrationStore, StoreKind};

#[derive(Debug, Parser)]
#[command(
    name = "forgejo-runner-agent",
    version,
    about = "Forgejo Actions runner agent: bind a registration credential and run jobs on a trusted host."
)]
struct Cli {
    /// Path to the install configuration file (TOML).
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
    /// Bind the registration credential for a server.
    Bind {
        /// Forgejo server base URL this credential binds to.
        #[arg(long = "server", value_name = "URL")]
        server: String,

        /// Runner registration uuid.
        #[arg(long = "uuid", value_name = "UUID")]
        uuid: String,

        /// Runner registration token.
        #[arg(long = "token", value_name = "TOKEN")]
        token: String,

        /// Credential store kind: file or keychain.
        #[arg(long = "store", value_name = "KIND", default_value = "file")]
        store: String,
    },
    /// Clear the stored registration credential for the configured server.
    Clear,
    /// Report server, store kind, and whether a credential is present.
    Status,
    /// Reveal the stored registration token to stdout (explicit reveal only).
    RevealToken,
}

/// A command failure together with its process exit code.
#[derive(Debug)]
struct CmdError {
    message: String,
    exit_code: i32,
}

impl CmdError {
    /// A usage error: exit code 2.
    fn usage(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 2,
        }
    }

    /// A generic failure: exit code 1.
    fn failure(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 1,
        }
    }

    /// A stub command: exit code 1.
    fn not_implemented(subcommand: &str) -> Self {
        Self {
            message: format!("not implemented: {subcommand}"),
            exit_code: 1,
        }
    }
}

fn main() {
    let cli = Cli::parse();
    let code = dispatch(cli);
    std::process::exit(code);
}

fn dispatch(cli: Cli) -> i32 {
    let command = cli.command.unwrap_or(Commands::OneJob {
        wait: false,
        wait_timeout: None,
    });

    let result = match command {
        Commands::OneJob { .. } => Err(CmdError::not_implemented("one-job")),
        Commands::Continuous => Err(CmdError::not_implemented("continuous")),
        Commands::Bind {
            server,
            uuid,
            token,
            store,
        } => run_bind(cli.config.as_deref(), &server, &uuid, &token, &store),
        Commands::Clear => run_clear(cli.config.as_deref()),
        Commands::Status => run_status(cli.config.as_deref()),
        Commands::RevealToken => run_reveal_token(cli.config.as_deref()),
    };

    match result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("forgejo-runner-agent: {}", err.message);
            err.exit_code
        }
    }
}

/// Require `--config` and load it; map config errors to exit code 2.
fn load_config(path: Option<&Path>) -> Result<Config, CmdError> {
    let path = path.ok_or_else(|| CmdError::usage("--config is required"))?;
    config::load(path).map_err(|err| CmdError::usage(err.to_string()))
}

/// Resolve the configured store kind into a `FileStore`, failing on `keychain`.
fn file_store_for(config: &Config) -> Result<FileStore, CmdError> {
    match config.store_kind().map_err(|err| CmdError::usage(err.to_string()))? {
        StoreKind::File => Ok(FileStore::new(config.data_dir().to_path_buf())),
        StoreKind::Keychain => Err(CmdError::usage(
            "keychain store is not implemented yet; set store = \"file\"",
        )),
    }
}

fn run_bind(
    config_path: Option<&Path>,
    server: &str,
    uuid: &str,
    token: &str,
    store: &str,
) -> Result<(), CmdError> {
    let config = load_config(config_path)?;

    let kind: StoreKind = store.parse().map_err(|err: crate::store::InvalidStoreKind| {
        CmdError::usage(format!("invalid --store value: {err}"))
    })?;
    if kind == StoreKind::Keychain {
        return Err(CmdError::usage(
            "keychain store is not implemented yet; use --store file",
        ));
    }

    let file_store = FileStore::new(config.data_dir().to_path_buf());
    let credential = RegistrationCredential {
        uuid: uuid.to_string(),
        token: token.to_string(),
    };
    file_store
        .save(server, &credential)
        .map_err(|err| CmdError::failure(err.to_string()))
}

fn run_clear(config_path: Option<&Path>) -> Result<(), CmdError> {
    let config = load_config(config_path)?;
    let server = config.server().map_err(|err| CmdError::usage(err.to_string()))?;
    let file_store = file_store_for(&config)?;
    file_store
        .clear(&server)
        .map(|_removed| ())
        .map_err(|err| CmdError::failure(err.to_string()))
}

fn run_status(config_path: Option<&Path>) -> Result<(), CmdError> {
    let config = load_config(config_path)?;
    let server = config.server().map_err(|err| CmdError::usage(err.to_string()))?;
    let file_store = file_store_for(&config)?;
    let present = file_store
        .is_present(&server)
        .map_err(|err| CmdError::failure(err.to_string()))?;

    println!("server={server}");
    println!("store={}", file_store.kind().as_str());
    println!(
        "credential={}",
        if present { "present" } else { "absent" }
    );
    Ok(())
}

fn run_reveal_token(config_path: Option<&Path>) -> Result<(), CmdError> {
    let config = load_config(config_path)?;
    let server = config.server().map_err(|err| CmdError::usage(err.to_string()))?;
    let file_store = file_store_for(&config)?;

    match file_store
        .load(&server)
        .map_err(|err| CmdError::failure(err.to_string()))?
    {
        Some(credential) => {
            println!("{}", credential.token);
            Ok(())
        }
        None => Err(CmdError::usage(format!(
            "no registration credential stored for server {server}"
        ))),
    }
}
