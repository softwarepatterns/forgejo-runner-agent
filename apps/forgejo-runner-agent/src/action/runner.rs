//! Dispatch a prepared action by `runs.using`: composite | node | docker.
//!
//! # Purpose
//!
//! This module owns the tail of the action pipeline: classify `runs.using`,
//! run JavaScript and Docker actions as host step processes, and hand composite
//! actions back to the job engine as nested steps. It is the only place that
//! knows how each action kind becomes a process (or a set of nested steps).
//!
//! # Design
//!
//! [`run_action`] is the pipeline entry: resolve → prepare → load manifest →
//! classify. Composite actions return their nested steps plus the resolved
//! `INPUT_*` env for those steps; node and docker actions are executed here and
//! return success/failure. Adding a new kind is one [`ActionKind`] variant, one
//! [`classify`] arm, and one small runner function — not a new subsystem.
//!
//! - **node** — `node {main}` with cwd = the action directory; env is the
//!   materialized step env plus `GITHUB_WORKSPACE` and `INPUT_*`.
//! - **docker** — `docker run --rm -v ws:ws -w ws [env] IMAGE`, building from a
//!   Dockerfile first when `runs.image` is a Dockerfile path. Requires a
//!   working `docker version` check.
//! - **composite** — no process here; the job engine recurses into the steps.
//!
//! # Requirements
//!
//! - `runs.using` values `node12`/`node16`/`node20`/`node24` (and any `node*`)
//!   MUST be treated as the node kind; `composite` and `docker` map directly;
//!   anything else MUST fail clearly.
//! - node and docker actions MUST stream their merged output through the caller
//!   log sink and stop the process tree on shutdown.
//! - A missing host tool (node/docker) MUST fail the step clearly.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::fetch::{self, Prepared};
use super::manifest;
use super::resolve;
use super::hex;
use crate::shell;
use crate::step::Step;

/// Errors produced anywhere in the action pipeline.
#[derive(Debug, thiserror::Error)]
pub enum ActionError {
    #[error("cannot parse action reference {uses:?}: {reason}")]
    Resolve { uses: String, reason: String },
    #[error("git is required to fetch remote actions but was not found on PATH")]
    GitMissing,
    #[error("failed to fetch action {url}@{ref_name}: {message}")]
    Fetch {
        url: String,
        ref_name: String,
        message: String,
    },
    #[error("failed to load action manifest {path}: {message}")]
    Manifest { path: PathBuf, message: String },
    #[error("action manifest is missing required field `{0}`")]
    MissingField(String),
    #[error("unsupported action kind {0:?}; expected composite, node*, or docker")]
    UnsupportedUsing(String),
    #[error("required action input {0:?} was not provided")]
    MissingInput(String),
    #[error("node is required to run JavaScript actions but was not found on PATH")]
    NodeMissing,
    #[error("failed to start action process: {0}")]
    Spawn(String),
    #[error("docker is unavailable: {0}")]
    DockerUnavailable(String),
    #[error("action I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("cancelled")]
    Cancelled,
}

/// How an action's `runs.using` dispatches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    Composite,
    Node,
    Docker,
}

/// Classify a `runs.using` value. Any `node*` prefix is the node kind.
pub fn classify(using: &str) -> Result<ActionKind, ActionError> {
    match using.trim() {
        "composite" => Ok(ActionKind::Composite),
        "docker" => Ok(ActionKind::Docker),
        other if other.starts_with("node") => Ok(ActionKind::Node),
        other => Err(ActionError::UnsupportedUsing(other.to_string())),
    }
}

/// The result of running an action step.
#[derive(Debug)]
pub enum ActionOutcome {
    /// A composite action: the nested steps plus the resolved `INPUT_*` env
    /// the nested steps must see. The job engine runs the steps itself.
    CompositeSteps {
        steps: Vec<Step>,
        input_env: HashMap<String, String>,
    },
    /// A node or docker action, already executed on the host.
    Executed { success: bool },
}

/// The inputs the action pipeline reads (all already interpolated by the
/// caller's expression engine).
pub struct ActionContext<'a> {
    /// Interpolated `with:` inputs (name → value).
    pub with: &'a HashMap<String, String>,
    /// The step's materialized environment (baseline, job env, step env, file
    /// env, agent pins).
    pub env: &'a HashMap<String, String>,
    /// The job workspace.
    pub workspace: &'a Path,
    /// The install data directory (action cache root).
    pub data_dir: &'a Path,
    /// Base URL for expanding `owner/repo@ref` references.
    pub default_actions_url: &'a str,
}

/// Resolve, prepare, and dispatch a `uses:` action step.
///
/// Composite actions return their nested steps; node and docker actions are
/// executed here. `emit` receives every masked log line (the caller wraps its
/// log stream); `shutdown` stops the action's process tree when set.
pub fn run_action(
    uses: &str,
    ctx: &ActionContext<'_>,
    emit: &mut dyn FnMut(&str),
    shutdown: &AtomicBool,
) -> Result<ActionOutcome, ActionError> {
    let reference = resolve::resolve(uses, ctx.default_actions_url)?;
    let prepared = fetch::prepare(&reference, ctx.data_dir, ctx.workspace)?;

    match prepared {
        Prepared::DockerImage { image } => {
            let env = docker_env(ctx.env, ctx.workspace, ctx.with);
            let success = run_docker_image(&image, &env, ctx.workspace, emit, shutdown)?;
            Ok(ActionOutcome::Executed { success })
        }
        Prepared::Action { dir } => dispatch(&dir, ctx, emit, shutdown),
    }
}

/// Dispatch a fetched/local action directory by `runs.using`.
fn dispatch(
    dir: &Path,
    ctx: &ActionContext<'_>,
    emit: &mut dyn FnMut(&str),
    shutdown: &AtomicBool,
) -> Result<ActionOutcome, ActionError> {
    let manifest = manifest::load_manifest(dir)?;
    let inputs = manifest::resolve_inputs(&manifest.inputs, ctx.with)?;

    match classify(&manifest.runs.using)? {
        ActionKind::Composite => Ok(ActionOutcome::CompositeSteps {
            steps: manifest.runs.steps,
            input_env: input_env(&inputs),
        }),
        ActionKind::Node => {
            let main = manifest
                .runs
                .main
                .as_deref()
                .filter(|m| !m.trim().is_empty())
                .ok_or_else(|| ActionError::MissingField("runs.main".to_string()))?;
            let env = action_env(ctx.env, ctx.workspace, &inputs);
            let success = run_node(dir, main, &env, emit, shutdown)?;
            Ok(ActionOutcome::Executed { success })
        }
        ActionKind::Docker => {
            let env = docker_env(ctx.env, ctx.workspace, &inputs);
            let success = run_docker(
                dir,
                manifest.runs.image.as_deref(),
                &env,
                ctx.workspace,
                emit,
                shutdown,
            )?;
            Ok(ActionOutcome::Executed { success })
        }
    }
}

/// Map an action input name to its `INPUT_*` env name (uppercase, non-alphanumeric → `_`).
fn input_env_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// The `INPUT_*` env map for resolved inputs.
fn input_env(inputs: &HashMap<String, String>) -> HashMap<String, String> {
    inputs
        .iter()
        .map(|(name, value)| (format!("INPUT_{}", input_env_name(name)), value.clone()))
        .collect()
}

/// The full node action env: the materialized step env plus `GITHUB_WORKSPACE`
/// and `INPUT_*`.
fn action_env(
    env: &HashMap<String, String>,
    workspace: &Path,
    inputs: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut out = env.clone();
    out.insert(
        "GITHUB_WORKSPACE".to_string(),
        workspace.display().to_string(),
    );
    out.extend(input_env(inputs));
    out
}

/// The curated docker container env: workspace pins, job token, and `INPUT_*`
/// only (the host's full environment is not copied into containers).
fn docker_env(
    env: &HashMap<String, String>,
    workspace: &Path,
    inputs: &HashMap<String, String>,
) -> HashMap<String, String> {
    let ws = workspace.display().to_string();
    let mut out = HashMap::new();
    out.insert("GITHUB_WORKSPACE".to_string(), ws.clone());
    out.insert("FORGEJO_WORKSPACE".to_string(), ws);
    for key in ["FORGEJO_TOKEN", "GITHUB_TOKEN"] {
        if let Some(value) = env.get(key) {
            out.insert(key.to_string(), value.clone());
        }
    }
    out.extend(input_env(inputs));
    out
}

/// Run a JavaScript action: `node {main}` with cwd = the action directory.
fn run_node(
    action_dir: &Path,
    main: &str,
    env: &HashMap<String, String>,
    emit: &mut dyn FnMut(&str),
    shutdown: &AtomicBool,
) -> Result<bool, ActionError> {
    if !shell::on_path("node") {
        return Err(ActionError::NodeMissing);
    }
    let script = action_dir.join(main);
    let child = shell::spawn_command("node", &[script.as_os_str().to_owned()], action_dir, env)
        .map_err(|err| ActionError::Spawn(err.to_string()))?;
    let status = stream_process(child, emit, shutdown)?;
    Ok(status.success())
}

/// Run a Docker image reference (`docker://…`).
fn run_docker_image(
    image: &str,
    env: &HashMap<String, String>,
    workspace: &Path,
    emit: &mut dyn FnMut(&str),
    shutdown: &AtomicBool,
) -> Result<bool, ActionError> {
    ensure_docker()?;
    docker_run(image, env, workspace, emit, shutdown)
}

/// Run a `using: docker` action: run `image` directly, or build from a
/// Dockerfile first.
fn run_docker(
    action_dir: &Path,
    image: Option<&str>,
    env: &HashMap<String, String>,
    workspace: &Path,
    emit: &mut dyn FnMut(&str),
    shutdown: &AtomicBool,
) -> Result<bool, ActionError> {
    ensure_docker()?;

    let image_name = match image.filter(|i| !i.trim().is_empty()) {
        Some(i) if i.starts_with("docker://") => i.trim_start_matches("docker://").to_string(),
        Some(dockerfile) => match build_image(action_dir, dockerfile, emit, shutdown)? {
            Some(tag) => tag,
            None => return Ok(false),
        },
        None => match build_image(action_dir, "Dockerfile", emit, shutdown)? {
            Some(tag) => tag,
            None => return Ok(false),
        },
    };

    docker_run(&image_name, env, workspace, emit, shutdown)
}

/// Fail clearly when the host has no working `docker` context.
fn ensure_docker() -> Result<(), ActionError> {
    if !shell::on_path("docker") {
        return Err(ActionError::DockerUnavailable(
            "docker is not on PATH".to_string(),
        ));
    }
    let status = Command::new("docker")
        .arg("version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(ActionError::DockerUnavailable(format!(
            "`docker version` exited with status {status}"
        ))),
        Err(err) => Err(ActionError::DockerUnavailable(format!(
            "cannot run `docker version`: {err}"
        ))),
    }
}

/// Build an image from a Dockerfile in the action directory. Returns `None`
/// (not an error) when the build fails, so the step reports a normal failure.
fn build_image(
    action_dir: &Path,
    dockerfile: &str,
    emit: &mut dyn FnMut(&str),
    shutdown: &AtomicBool,
) -> Result<Option<String>, ActionError> {
    let tag = image_tag(action_dir);
    let dockerfile_path = action_dir.join(dockerfile);
    let args: Vec<OsString> = vec![
        "build".into(),
        "-f".into(),
        dockerfile_path.as_os_str().to_owned(),
        "-t".into(),
        tag.clone().into(),
        action_dir.as_os_str().to_owned(),
    ];
    let child = shell::spawn_command("docker", &args, action_dir, &HashMap::new())
        .map_err(|err| ActionError::Spawn(err.to_string()))?;
    let status = stream_process(child, emit, shutdown)?;
    Ok(if status.success() { Some(tag) } else { None })
}

/// A stable tag for an image built from `action_dir`.
fn image_tag(action_dir: &Path) -> String {
    let digest = Sha256::digest(action_dir.as_os_str().to_string_lossy().as_bytes());
    format!("forgejo-runner-agent-action-{}", hex(&digest[..8]))
}

/// `docker run --rm -v ws:ws -w ws [env] IMAGE`.
fn docker_run(
    image: &str,
    env: &HashMap<String, String>,
    workspace: &Path,
    emit: &mut dyn FnMut(&str),
    shutdown: &AtomicBool,
) -> Result<bool, ActionError> {
    let ws = workspace.display().to_string();
    let mut args: Vec<OsString> = vec![
        "run".into(),
        "--rm".into(),
        "-v".into(),
        format!("{ws}:{ws}").into(),
        "-w".into(),
        ws.into(),
    ];
    for (key, value) in env {
        args.push("-e".into());
        args.push(format!("{key}={value}").into());
    }
    args.push(image.into());

    let child = shell::spawn_command("docker", &args, workspace, &HashMap::new())
        .map_err(|err| ActionError::Spawn(err.to_string()))?;
    let status = stream_process(child, emit, shutdown)?;
    Ok(status.success())
}

/// How often the shutdown flag is checked while an action streams no output.
const POLL: Duration = Duration::from_millis(100);

/// Read a child's merged stdout/stderr, emit every line, and wait for exit.
///
/// Mirrors the job engine's step streaming: on shutdown the process tree is
/// killed and `Cancelled` is returned.
fn stream_process(
    mut child: shell::StepProcess,
    emit: &mut dyn FnMut(&str),
    shutdown: &AtomicBool,
) -> Result<ExitStatus, ActionError> {
    let stdout = child
        .take_stdout()
        .ok_or_else(|| ActionError::Spawn("child stdout is not piped".to_string()))?;
    let stderr = child
        .take_stderr()
        .ok_or_else(|| ActionError::Spawn("child stderr is not piped".to_string()))?;

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let tx_out = tx.clone();
    let out_thread = std::thread::spawn(move || pump(stdout, tx_out));
    let err_thread = std::thread::spawn(move || pump(stderr, tx));

    loop {
        match rx.recv_timeout(POLL) {
            Ok(line) => emit(String::from_utf8_lossy(&line).as_ref()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if shutdown.load(Ordering::SeqCst) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ActionError::Cancelled);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let _ = out_thread.join();
    let _ = err_thread.join();
    Ok(child.wait()?)
}

/// Pump a reader's lines into a channel, stripping `\n` and a trailing `\r`.
fn pump<R: io::Read>(reader: R, tx: mpsc::Sender<Vec<u8>>) {
    let mut reader = io::BufReader::new(reader);
    let mut buf: Vec<u8> = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                if buf.last() == Some(&b'\n') {
                    buf.pop();
                }
                if buf.last() == Some(&b'\r') {
                    buf.pop();
                }
                if tx.send(buf.clone()).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_composite_node_and_docker() {
        assert_eq!(classify("composite").unwrap(), ActionKind::Composite);
        assert_eq!(classify("docker").unwrap(), ActionKind::Docker);
        for using in ["node", "node12", "node16", "node20", "node24"] {
            assert_eq!(classify(using).unwrap(), ActionKind::Node);
        }
    }

    #[test]
    fn classify_rejects_unknown_using() {
        assert!(matches!(
            classify("python"),
            Err(ActionError::UnsupportedUsing(_))
        ));
    }

    #[test]
    fn input_env_name_uppercases_and_replaces_non_alnum() {
        assert_eq!(input_env_name("foo"), "FOO");
        assert_eq!(input_env_name("foo-bar"), "FOO_BAR");
        assert_eq!(input_env_name("foo.bar"), "FOO_BAR");
        assert_eq!(input_env_name("fetch-depth"), "FETCH_DEPTH");
    }

    #[test]
    fn input_env_prefixes_input() {
        let inputs = HashMap::from([("foo-bar".to_string(), "1".to_string())]);
        let env = input_env(&inputs);
        assert_eq!(env.get("INPUT_FOO_BAR").map(String::as_str), Some("1"));
    }

    #[test]
    fn image_tag_is_stable_per_directory() {
        let a = image_tag(Path::new("/ws/actions/a"));
        let b = image_tag(Path::new("/ws/actions/a"));
        assert_eq!(a, b);
        assert_ne!(a, image_tag(Path::new("/ws/actions/b")));
    }
}
