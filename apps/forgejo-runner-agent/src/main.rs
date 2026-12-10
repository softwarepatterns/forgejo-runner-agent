//! `forgejo-runner-agent` — CLI entry point.
//!
//! # Purpose
//!
//! Parse the operator's command line for `forgejo-runner-agent` and dispatch to
//! the selected mode. This file owns the clap surface and the process exit
//! status. It declares and claims work over the runner protocol, and — for
//! `one-job` — runs the claimed job's `run:` steps.
//!
//! # Design
//!
//! A single clap `derive` parser defines one root command with a global
//! `--config <PATH>` option and six subcommands: `one-job` (the default when no
//! subcommand is given), `continuous`, `bind`, `clear`, `status`, and
//! `reveal-token`. `bind`, `clear`, `status`, and `reveal-token` operate on the
//! registration credential store and are implemented. `one-job` loads the
//! config and stored credential, declares the runner labels and version, and
//! fetches exactly one task (capacity one, `tasksVersion` 0); with a task it
//! hands off to the `job` module to run the job's `run:` steps and report
//! results. `--wait` polls every two seconds until a task is assigned or a
//! shutdown signal arrives. `continuous` is a stub that exits 1 until the poll
//! loop is implemented.
//!
//! Exit codes are 0 (success), 1 (generic failure / not implemented), and 2
//! (usage, missing or invalid config, `keychain` requested while
//! unimplemented, not authenticated, or no task available in `one-job`). Only
//! `reveal-token` writes the token to stdout, and then nothing else.
//!
//! # Requirements
//!
//! - The binary MUST be named `forgejo-runner-agent`.
//! - Invoking the binary with no subcommand MUST behave as `one-job`.
//! - `--help` / `-h` and `--version` / `-V` MUST exit 0.
//! - `--config` MUST be required for `bind`, `clear`, `status`,
//!   `reveal-token`, and `one-job`; when missing, the command MUST exit 2 with
//!   a message that `--config` is required.
//! - `bind` MUST take `--server`, `--uuid`, and `--token` as flags, with
//!   optional `--store file|keychain` defaulting to `file`.
//! - `clear`, `status`, `reveal-token`, and `one-job` MUST take the server from
//!   the config file's `server` field.
//! - The token MUST never be printed except by `reveal-token` (token bytes plus
//!   a newline, nothing else on stdout).
//! - `one-job` MUST require a non-empty `labels` list and a stored registration
//!   credential; a missing credential MUST exit 2 as not authenticated, and a
//!   missing or empty `labels` list MUST exit 2 as a usage error.
//! - `one-job` MUST declare the runner version and labels, then fetch one task.
//!   With no task (and `--wait` not set) it MUST print
//!   `forgejo-runner-agent: no task` to stderr and exit 2; with a task it MUST
//!   print `forgejo-runner-agent: task id=<id>` to stderr and run the job's
//!   `run:` steps, exiting 0 on success and 1 on a failed job. With `--wait`
//!   set it MUST poll every two seconds until a task is assigned or a shutdown
//!   signal arrives; `--wait-timeout` is accepted but not parsed in this slice.
//! - `continuous` MUST print
//!   `forgejo-runner-agent: not implemented: continuous` to stderr and exit 1.
//!
//! # Examples
//!
//! ```text
//! cargo run -p forgejo-runner-agent -- -c config.toml bind \
//!   --server https://forgejo.example.com --uuid <UUID> --token <TOKEN>
//! cargo run -p forgejo-runner-agent -- -c config.toml status
//! cargo run -p forgejo-runner-agent -- -c config.toml reveal-token
//! cargo run -p forgejo-runner-agent -- -c config.toml clear
//! cargo run -p forgejo-runner-agent -- -c config.toml one-job
//! ```

mod config;
mod credential;
mod expr;
mod job;
mod mask;
mod protocol;
mod shell;
mod step_state;
mod store;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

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
        /// Wait until a task is assigned instead of exiting when none is
        /// available. Accepted but not honored in this slice (no poll loop).
        #[arg(short = 'w', long = "wait")]
        wait: bool,

        /// Maximum time to wait for a task (e.g. "30m"); accepted as text, not
        /// yet parsed or honored.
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
        Commands::OneJob { wait, wait_timeout } => {
            run_one_job(cli.config.as_deref(), wait, wait_timeout.as_deref())
        }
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

/// Set once by the Ctrl-C / SIGTERM handler to interrupt the `--wait` poll.
static SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// Install a shutdown handler that flips `SHUTDOWN`. Ignored if a handler is
/// already installed (for example by a parent in a future `continuous` mode).
fn install_shutdown_handler() {
    let _ = ctrlc::set_handler(|| SHUTDOWN.store(true, Ordering::SeqCst));
}

/// Run `one-job`: declare labels and version, fetch one task (polling with
/// `--wait`), run its `run:` steps, and report the outcome.
fn run_one_job(
    config_path: Option<&Path>,
    wait: bool,
    _wait_timeout: Option<&str>,
) -> Result<(), CmdError> {
    let config = load_config(config_path)?;
    let server = config.server().map_err(|err| CmdError::usage(err.to_string()))?;

    // Labels are the capability contract for one-job: require them rather than
    // declaring an empty (unmatchable) runner.
    let labels = config.labels().map_err(|err| CmdError::usage(err.to_string()))?;
    if labels.is_empty() {
        return Err(CmdError::usage(
            "labels must be a non-empty list in config for one-job",
        ));
    }

    let file_store = file_store_for(&config)?;
    let credential = file_store
        .load(&server)
        .map_err(|err| CmdError::failure(err.to_string()))?
        .ok_or_else(|| CmdError::usage("not authenticated"))?;

    let client = protocol::ProtocolClient::new(&server, credential.uuid, credential.token)
        .map_err(|err| CmdError::failure(err.to_string()))?;

    client
        .declare(config.version(), labels)
        .map_err(|err| CmdError::failure(err.to_string()))?;

    let mut task = client
        .fetch_task(0, 1)
        .map_err(|err| CmdError::failure(err.to_string()))?;

    if task.is_none() && wait {
        install_shutdown_handler();
        while task.is_none() && !SHUTDOWN.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_secs(2));
            task = client
                .fetch_task(0, 1)
                .map_err(|err| CmdError::failure(err.to_string()))?;
        }
        if task.is_none() {
            return Err(CmdError::usage("no task (interrupted)"));
        }
    }

    match task {
        None => Err(CmdError::usage("no task")),
        Some(task) => {
            eprintln!("forgejo-runner-agent: task id={}", task.id);
            job::run_job(&task, config.data_dir(), &client)
                .map_err(|err| CmdError::failure(err.to_string()))
        }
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
