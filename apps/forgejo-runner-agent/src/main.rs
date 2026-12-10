//! `forgejo-runner-agent` — CLI entry point.
//!
//! # Purpose
//!
//! Parse the operator's command line for `forgejo-runner-agent` and dispatch to
//! the selected mode. This file owns the clap surface and the process exit
//! status. It declares and claims work over the runner protocol, and — for
//! `one-job` — runs the claimed job's steps.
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
//! hands off to the `job` module to run the job's steps (`run:` and `uses:`) and
//! report results. `--wait` polls every two seconds until a task is assigned, a
//! `--wait-timeout` fires, or a shutdown signal arrives. `continuous` declares
//! once, then polls and runs jobs (capacity one) in a loop until a shutdown
//! signal arrives; a signal arriving mid-job stops the current step, reports
//! `Cancelled`, and exits 0.
//!
//! Exit codes are 0 (success, or a clean shutdown in `continuous`), 1 (generic
//! failure, or a one-job cancelled by SIGINT/SIGTERM), and 2 (usage, missing or
//! invalid config, `keychain` requested but the OS credential store failed, not
//! authenticated, or no task available in `one-job`). Only `reveal-token`
//! writes the token to stdout, and then nothing else.
//!
//! # Requirements
//!
//! - The binary MUST be named `forgejo-runner-agent`.
//! - Invoking the binary with no subcommand MUST behave as `one-job`.
//! - `--help` / `-h` and `--version` / `-V` MUST exit 0.
//! - `--config` MUST be required for `bind`, `clear`, `status`,
//!   `reveal-token`, and `one-job`; when missing, the command MUST exit 2 with
//!   a message that `--config` is required.
//! - `bind` MUST take `--server` and `--store file|keychain` (default `file`),
//!   and accept the registration uuid and token through `--uuid` and `--token`
//!   flags, an optional `--token-file` path, or — when a required value is
//!   omitted and stdin is a TTY — prompts (`Uuid: ` echoed, `Token: ` with echo
//!   disabled). Supplying both `--token` and `--token-file` MUST exit 2. A
//!   required value omitted while stdin is not a TTY MUST exit 2. The uuid and
//!   token MUST never be read from process environment variables.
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
//!   steps (`run:` and `uses:`), exiting 0 on success and 1 on a failed job. A SIGINT/SIGTERM
//!   received while the job runs MUST stop the current step, report `Cancelled`,
//!   and exit 1 with `cancelled` on stderr. With `--wait` set it MUST poll every
//!   two seconds until a task is assigned, a `--wait-timeout` fires (exit 2, `no
//!   task`), or a shutdown signal arrives.
//! - `continuous` MUST declare once, then poll and run jobs (capacity one) in a
//!   loop until a shutdown signal arrives, exiting 0 on a clean shutdown. A job
//!   failure MUST be logged to stderr and the loop MUST continue. A shutdown
//!   signal arriving mid-job MUST stop the current step, report `Cancelled`, and
//!   exit 0; one arriving between jobs exits 0 without claiming more work.
//!
//! # Examples
//!
//! ```text
//! cargo run -p forgejo-runner-agent -- -c config.toml bind \
//!   --server https://forgejo.example.com --uuid <UUID> --token <TOKEN>
//! cargo run -p forgejo-runner-agent -- -c config.toml bind \
//!   --server https://forgejo.example.com --uuid <UUID> --token-file token.txt
//! cargo run -p forgejo-runner-agent -- -c config.toml status
//! cargo run -p forgejo-runner-agent -- -c config.toml reveal-token
//! cargo run -p forgejo-runner-agent -- -c config.toml clear
//! cargo run -p forgejo-runner-agent -- -c config.toml one-job
//! ```

mod action;
mod config;
mod credential;
mod env_scopes;
mod expr;
mod job;
mod mask;
mod protocol;
mod shell;
mod step;
mod step_state;
mod store;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::{Parser, Subcommand};

use crate::config::Config;
use crate::credential::RegistrationCredential;
use crate::job::JobError;
use crate::store::{FileStore, KeychainStore, RegistrationStore, StoreError, StoreKind};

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
        /// available.
        #[arg(short = 'w', long = "wait")]
        wait: bool,

        /// Maximum time to wait for a task when `--wait` is set: a bare number
        /// of seconds, or a number with a `s`/`m`/`h` unit (e.g. "30s", "5m",
        /// "1h"). Ignored when `--wait` is not set.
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

        /// Runner registration uuid. Prompted (`Uuid: `, echoed) when omitted
        /// and stdin is a TTY; required when stdin is not a TTY.
        #[arg(long = "uuid", value_name = "UUID")]
        uuid: Option<String>,

        /// Runner registration token. Prompted (`Token: `, echo disabled) when
        /// omitted and stdin is a TTY; required when stdin is not a TTY.
        #[arg(long = "token", value_name = "TOKEN")]
        token: Option<String>,

        /// Read the runner registration token from this file (a trailing
        /// newline is trimmed). Conflicts with `--token`.
        #[arg(long = "token-file", value_name = "PATH")]
        token_file: Option<PathBuf>,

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
        Commands::Continuous => run_continuous(cli.config.as_deref()),
        Commands::Bind {
            server,
            uuid,
            token,
            token_file,
            store,
        } => run_bind(
            cli.config.as_deref(),
            &server,
            uuid,
            token,
            token_file,
            &store,
        ),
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

/// Resolve the configured store kind into a concrete credential store backend.
fn store_for(config: &Config) -> Result<Box<dyn RegistrationStore>, CmdError> {
    match config.store_kind().map_err(|err| CmdError::usage(err.to_string()))? {
        StoreKind::File => Ok(Box::new(FileStore::new(config.data_dir().to_path_buf()))),
        StoreKind::Keychain => Ok(Box::new(KeychainStore::new())),
    }
}

/// Map a credential-store error to a command error. A keychain (OS credential
/// store) failure is a usage error (exit 2): the operator asked for `keychain`
/// and it was unavailable, and there is no fallback to `file`. File and JSON
/// errors remain generic failures.
fn store_error(err: StoreError) -> CmdError {
    if err.is_keychain() {
        CmdError::usage(err.to_string())
    } else {
        CmdError::failure(err.to_string())
    }
}

/// Seconds between `FetchTask` polls when no task is assigned.
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Set once by the Ctrl-C / SIGTERM handler to request an orderly shutdown of
/// the `one-job --wait` poll loop and the `continuous` loop.
static SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// Install a shutdown handler that flips `SHUTDOWN`. The `ctrlc` crate (with
/// its `termination` feature) runs the handler on Ctrl-C/SIGINT everywhere, and
/// additionally on SIGTERM/SIGHUP on Unix and CTRL_CLOSE_EVENT on Windows. The
/// ignored error covers the case where a handler is already installed (only one
/// invocation runs per process: either `one-job` or `continuous`).
fn install_shutdown_handler() {
    let _ = ctrlc::set_handler(|| SHUTDOWN.store(true, Ordering::SeqCst));
}

/// Run `one-job`: declare labels and version, fetch one task (polling with
/// `--wait`, optionally bounded by `--wait-timeout`), run its steps, and
/// report the outcome.
fn run_one_job(
    config_path: Option<&Path>,
    wait: bool,
    wait_timeout: Option<&str>,
) -> Result<(), CmdError> {
    // `--wait-timeout` only has meaning with `--wait`; otherwise it is ignored.
    // Parsed first so an invalid value fails fast (exit 2) before any config or
    // network I/O.
    let timeout = if wait {
        wait_timeout
            .map(parse_duration_timeout)
            .transpose()
            .map_err(CmdError::usage)?
    } else {
        None
    };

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

    let file_store = store_for(&config)?;
    let credential = file_store
        .load(&server)
        .map_err(store_error)?
        .ok_or_else(|| CmdError::usage("not authenticated"))?;

    let client = protocol::ProtocolClient::new(&server, credential.uuid, credential.token)
        .map_err(|err| CmdError::failure(err.to_string()))?;

    client
        .declare(config.version(), labels)
        .map_err(|err| CmdError::failure(err.to_string()))?;

    // Install the shutdown handler before fetching or running a job so a
    // SIGINT/SIGTERM is honored both in the wait poll and mid-job.
    install_shutdown_handler();

    let mut task = client
        .fetch_task(0, 1)
        .map_err(|err| CmdError::failure(err.to_string()))?;

    if task.is_none() && wait {
        let started = std::time::Instant::now();
        while task.is_none() && !SHUTDOWN.load(Ordering::SeqCst) {
            if timeout.is_some_and(|t| started.elapsed() >= t) {
                // Same exit status as an empty queue: callers distinguish
                // "no task" from "job failed".
                return Err(CmdError::usage("no task"));
            }
            std::thread::sleep(POLL_INTERVAL);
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
            job::run_job(
                &task,
                config.data_dir(),
                config.default_actions_url(),
                &client,
                &SHUTDOWN,
            )
            .map_err(|err| CmdError::failure(err.to_string()))
        }
    }
}

/// Parse a `--wait-timeout` value into a `Duration`.
///
/// A bare number is seconds; a trailing `s`, `m`, or `h` unit multiplies the
/// number by 1, 60, or 3600 seconds respectively (`30s`, `5m`, `1h`). Any
/// other form (empty, non-numeric, or an unknown unit) is an error the caller
/// maps to exit code 2 (usage).
fn parse_duration_timeout(value: &str) -> Result<Duration, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(
            "--wait-timeout requires a duration like \"30s\", \"5m\", or \"1h\"".to_string(),
        );
    }

    let (digits, unit) = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .map(|index| trimmed.split_at(index))
        .unwrap_or((trimmed, ""));

    if digits.is_empty() {
        return Err(format!("invalid --wait-timeout {trimmed:?}: missing a number"));
    }

    let seconds: u64 = digits
        .parse()
        .map_err(|_| format!("invalid --wait-timeout {trimmed:?}: {digits:?} is not a number"))?;

    let multiplier: u64 = match unit {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        other => {
            return Err(format!(
                "invalid --wait-timeout {trimmed:?}: unknown unit {other:?}; expected \"s\", \"m\", or \"h\""
            ));
        }
    };

    let total = seconds
        .checked_mul(multiplier)
        .ok_or_else(|| format!("--wait-timeout {trimmed:?} is too large"))?;

    Ok(Duration::from_secs(total))
}

/// Run `continuous`: declare once, then poll and run jobs (capacity one) in a
/// loop until a shutdown signal arrives.
///
/// A shutdown signal arriving between jobs exits 0 without claiming more work;
/// one arriving mid-job stops the current step, reports `Cancelled`, and then
/// exits 0. A job failure is logged to stderr and the loop continues; a fetch
/// error is logged and the loop retries after a poll interval.
fn run_continuous(config_path: Option<&Path>) -> Result<(), CmdError> {
    let config = load_config(config_path)?;
    let server = config.server().map_err(|err| CmdError::usage(err.to_string()))?;

    let labels = config.labels().map_err(|err| CmdError::usage(err.to_string()))?;
    if labels.is_empty() {
        return Err(CmdError::usage(
            "labels must be a non-empty list in config for continuous",
        ));
    }

    let file_store = store_for(&config)?;
    let credential = file_store
        .load(&server)
        .map_err(store_error)?
        .ok_or_else(|| CmdError::usage("not authenticated"))?;

    let client = protocol::ProtocolClient::new(&server, credential.uuid, credential.token)
        .map_err(|err| CmdError::failure(err.to_string()))?;

    // Declare once at start: labels and version are the capability contract for
    // every job this invocation may claim.
    client
        .declare(config.version(), labels)
        .map_err(|err| CmdError::failure(err.to_string()))?;

    install_shutdown_handler();

    while !SHUTDOWN.load(Ordering::SeqCst) {
        match client.fetch_task(0, 1) {
            Ok(Some(task)) => {
                eprintln!("forgejo-runner-agent: task id={}", task.id);
                // Capacity one: no fetch happens while a job runs. A job error
                // is logged and the loop continues; a mid-job shutdown signal
                // stops the step and reports Cancelled, then exits the loop 0.
                if let Err(err) = job::run_job(
                    &task,
                    config.data_dir(),
                    config.default_actions_url(),
                    &client,
                    &SHUTDOWN,
                ) {
                    if matches!(err, JobError::Cancelled) {
                        break;
                    }
                    eprintln!("forgejo-runner-agent: job failed: {err}");
                }
            }
            Ok(None) => std::thread::sleep(POLL_INTERVAL),
            Err(err) => {
                eprintln!("forgejo-runner-agent: fetch task failed: {err}");
                std::thread::sleep(POLL_INTERVAL);
            }
        }
    }

    // Clean shutdown received between jobs or mid-job: exit 0.
    Ok(())
}

/// Resolve the bind registration credential from flags, an optional token
/// file, and — when a required value is missing and stdin is a TTY — prompts.
///
/// Rules (LOCKED):
/// - `--token` and `--token-file` are mutually exclusive; supplying both is a
///   usage error (exit 2).
/// - `--uuid`, when omitted and stdin is a TTY, is prompted (`Uuid: `, echoed);
///   omitted with no TTY is a usage error.
/// - The token comes from `--token`, else `--token-file` (trailing newline
///   trimmed), else a no-echo `Token: ` prompt when stdin is a TTY, else a
///   usage error.
///
/// The credential is never read from process environment variables.
fn resolve_bind_credential(
    uuid: Option<String>,
    token: Option<String>,
    token_file: Option<PathBuf>,
    is_tty: bool,
) -> Result<(String, String), CmdError> {
    if token.is_some() && token_file.is_some() {
        return Err(CmdError::usage(
            "--token and --token-file are mutually exclusive; supply exactly one",
        ));
    }

    let uuid = match uuid {
        Some(uuid) => uuid,
        None if is_tty => prompt_uuid()?,
        None => {
            return Err(CmdError::usage(
                "uuid is required: pass --uuid (stdin is not a TTY, so no prompt)",
            ))
        }
    };

    let token = match token {
        Some(token) => token,
        None => match token_file {
            Some(path) => read_token_file(&path)?,
            None if is_tty => prompt_token()?,
            None => {
                return Err(CmdError::usage(
                    "token is required: pass --token or --token-file (stdin is not a TTY, so no prompt)",
                ))
            }
        },
    };

    Ok((uuid, token))
}

/// Prompt `Uuid: ` on stderr and read one line from stdin (echoed), trimming
/// surrounding whitespace. Only called when stdin is a TTY.
fn prompt_uuid() -> Result<String, CmdError> {
    eprint!("Uuid: ");
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|err| CmdError::failure(format!("failed to read uuid: {err}")))?;
    Ok(line.trim().to_string())
}

/// Prompt `Token: ` on stderr and read one line from the TTY with echo
/// disabled, trimming surrounding whitespace. Only called when stdin is a TTY.
fn prompt_token() -> Result<String, CmdError> {
    eprint!("Token: ");
    rpassword::read_password()
        .map(|token| token.trim().to_string())
        .map_err(|err| CmdError::failure(format!("failed to read token: {err}")))
}

/// Read a registration token from `path`, trimming a trailing newline (and a
/// trailing `\r` for CRLF files). The remainder is used verbatim.
fn read_token_file(path: &Path) -> Result<String, CmdError> {
    let contents = std::fs::read_to_string(path).map_err(|err| {
        CmdError::failure(format!("cannot read --token-file {}: {err}", path.display()))
    })?;
    Ok(contents.trim_end_matches(['\r', '\n']).to_string())
}

fn run_bind(
    config_path: Option<&Path>,
    server: &str,
    uuid: Option<String>,
    token: Option<String>,
    token_file: Option<PathBuf>,
    store: &str,
) -> Result<(), CmdError> {
    let config = load_config(config_path)?;

    // Resolve uuid/token (flag, token file, or TTY prompt) before touching the
    // store, so a failed intake leaves any prior credential intact.
    let is_tty = std::io::stdin().is_terminal();
    let (uuid, token) = resolve_bind_credential(uuid, token, token_file, is_tty)?;

    let kind: StoreKind = store.parse().map_err(|err: crate::store::InvalidStoreKind| {
        CmdError::usage(format!("invalid --store value: {err}"))
    })?;
    let store: Box<dyn RegistrationStore> = match kind {
        StoreKind::File => Box::new(FileStore::new(config.data_dir().to_path_buf())),
        StoreKind::Keychain => Box::new(KeychainStore::new()),
    };

    let credential = RegistrationCredential { uuid, token };
    store
        .save(server, &credential)
        .map_err(store_error)
}

fn run_clear(config_path: Option<&Path>) -> Result<(), CmdError> {
    let config = load_config(config_path)?;
    let server = config.server().map_err(|err| CmdError::usage(err.to_string()))?;
    let file_store = store_for(&config)?;
    file_store
        .clear(&server)
        .map(|_removed| ())
        .map_err(store_error)
}

fn run_status(config_path: Option<&Path>) -> Result<(), CmdError> {
    let config = load_config(config_path)?;
    let server = config.server().map_err(|err| CmdError::usage(err.to_string()))?;
    let file_store = store_for(&config)?;
    let present = file_store
        .is_present(&server)
        .map_err(store_error)?;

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
    let file_store = store_for(&config)?;

    match file_store
        .load(&server)
        .map_err(store_error)?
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Write `contents` to a unique temp file and return its path.
    fn temp_file(contents: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "forgejo-runner-agent-bind-test-{}-{n}",
            std::process::id()
        ));
        std::fs::write(&path, contents).expect("write temp file");
        path
    }

    #[test]
    fn wait_timeout_plain_number_is_seconds() {
        assert_eq!(
            parse_duration_timeout("30").expect("seconds"),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn wait_timeout_suffixes() {
        assert_eq!(
            parse_duration_timeout("30s").expect("s"),
            Duration::from_secs(30)
        );
        assert_eq!(
            parse_duration_timeout("5m").expect("m"),
            Duration::from_secs(300)
        );
        assert_eq!(
            parse_duration_timeout("1h").expect("h"),
            Duration::from_secs(3600)
        );
        assert_eq!(
            parse_duration_timeout("2h").expect("h"),
            Duration::from_secs(7200)
        );
    }

    #[test]
    fn wait_timeout_trims_whitespace() {
        assert_eq!(
            parse_duration_timeout(" 45 ").expect("trimmed"),
            Duration::from_secs(45)
        );
    }

    #[test]
    fn wait_timeout_zero_is_valid() {
        assert_eq!(parse_duration_timeout("0").expect("zero"), Duration::ZERO);
    }

    #[test]
    fn wait_timeout_rejects_empty() {
        assert!(parse_duration_timeout("").is_err());
        assert!(parse_duration_timeout("   ").is_err());
    }

    #[test]
    fn wait_timeout_rejects_missing_number() {
        assert!(parse_duration_timeout("s").is_err());
        assert!(parse_duration_timeout("m").is_err());
        assert!(parse_duration_timeout("h").is_err());
    }

    #[test]
    fn wait_timeout_rejects_unknown_unit() {
        assert!(parse_duration_timeout("30x").is_err());
        assert!(parse_duration_timeout("30ms").is_err());
        assert!(parse_duration_timeout("30ss").is_err());
    }

    #[test]
    fn wait_timeout_rejects_negative_and_fractional() {
        assert!(parse_duration_timeout("-30s").is_err());
        assert!(parse_duration_timeout("1.5h").is_err());
    }

    #[test]
    fn wait_timeout_rejects_overflow() {
        assert!(parse_duration_timeout("18446744073709551616s").is_err());
    }

    #[test]
    fn token_file_trims_trailing_newline() {
        let path = temp_file("secret-token\n");
        assert_eq!(read_token_file(&path).expect("read"), "secret-token");
        std::fs::remove_file(&path).expect("cleanup");
    }

    #[test]
    fn token_file_trims_crlf_and_preserves_inner_content() {
        let path = temp_file("secret-token\r\n");
        assert_eq!(read_token_file(&path).expect("read"), "secret-token");
        std::fs::remove_file(&path).expect("cleanup");
    }

    #[test]
    fn token_file_without_trailing_newline_is_unchanged() {
        let path = temp_file("secret-token");
        assert_eq!(read_token_file(&path).expect("read"), "secret-token");
        std::fs::remove_file(&path).expect("cleanup");
    }

    #[test]
    fn token_file_missing_is_an_error() {
        let path = std::env::temp_dir().join(format!(
            "forgejo-runner-agent-bind-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        assert!(read_token_file(&path).is_err());
    }

    #[test]
    fn bind_conflict_between_token_and_token_file_is_usage_error() {
        let err = resolve_bind_credential(
            Some("uuid".into()),
            Some("token".into()),
            Some(PathBuf::from("token.txt")),
            false,
        )
        .expect_err("conflict");
        assert_eq!(err.exit_code, 2);
    }

    #[test]
    fn bind_resolves_all_flags_without_tty() {
        let (uuid, token) = resolve_bind_credential(
            Some("my-uuid".into()),
            Some("my-token".into()),
            None,
            false,
        )
        .expect("resolve");
        assert_eq!(uuid, "my-uuid");
        assert_eq!(token, "my-token");
    }

    #[test]
    fn bind_resolves_token_from_file_without_tty() {
        let path = temp_file("file-token\n");
        let (uuid, token) = resolve_bind_credential(
            Some("my-uuid".into()),
            None,
            Some(path.clone()),
            false,
        )
        .expect("resolve");
        assert_eq!(uuid, "my-uuid");
        assert_eq!(token, "file-token");
        std::fs::remove_file(&path).expect("cleanup");
    }

    #[test]
    fn bind_missing_uuid_without_tty_is_usage_error() {
        let err = resolve_bind_credential(None, Some("token".into()), None, false)
            .expect_err("missing uuid");
        assert_eq!(err.exit_code, 2);
    }

    #[test]
    fn bind_missing_token_without_tty_is_usage_error() {
        let err = resolve_bind_credential(Some("uuid".into()), None, None, false)
            .expect_err("missing token");
        assert_eq!(err.exit_code, 2);
    }
}
