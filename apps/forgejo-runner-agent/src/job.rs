//! Job execution: parse a task's workflow, run its steps, report logs.
//!
//! # Purpose
//!
//! This module owns turning an assigned runner-protocol `Task` into one job
//! execution on the host: parse the per-job workflow, build the workspace, run
//! every step — `run:` through its own shell and `uses:` through the action
//! pipeline — in order, stream masked logs to Forgejo and local stdout, and
//! report the terminal result. It is the only place that reads
//! `workflowPayload`, constructs the workspace, and drives the `UpdateLog` /
//! `UpdateTask` reporting calls.
//!
//! # Design
//!
//! `run_job` is the entry point. It extracts the job token from the task
//! `context` (or `secrets`), builds a `Masker`, and runs the job through a
//! `LogStream` that masks and streams every line. Execution parses the payload
//! into exactly one job (more than one is an error), creates the workspace at
//! `<data_dir>/workspaces/task-<id>/`, and runs steps through one recursive
//! step runner:
//!
//! - **`run:` step** — resolve the shell, write the script under
//!   `.agent-scripts/`, and spawn the interpreter with stdout and stderr merged
//!   into one masked log stream.
//! - **`uses:` step** — resolve, fetch, read `action.yml`, and dispatch by
//!   `runs.using` via the `action` module. Composite actions expand to nested
//!   steps run by this same runner at `depth + 1` (bounded); node/docker
//!   actions execute as a step process.
//!
//! A nonzero step exit (or a failed action) fails the job unless the step sets
//! `continue-on-error`. The workspace is removed best-effort on completion.
//!
//! # Scoped simplifications (this slice)
//!
//! - **Expressions support a fixed subset.** `if:` and `${{ }}` in `run`,
//!   `shell`, `working-directory`, `env`, and action `with:` inputs are
//!   evaluated by the `expr` module; unsupported constructs fail the step.
//!   `continue-on-error` as an expression is not yet evaluated.
//! - **`workflowPayload` is accepted in both server forms.** The YAML string is
//!   used directly when it contains `jobs:`; otherwise it is treated as
//!   base64 (base64 cannot contain `:`), decoded, and then parsed. A JSON
//!   object payload is an error.
//! - **Env is one scope stack, not ad-hoc maps.** The whole job shares an
//!   [`EnvScopes`] stack: process baseline, job `env`, composite-action inputs,
//!   step `env`, file env, and agent pins, flattened once per step.
//!   `FORGEJO_ENV`, `FORGEJO_OUTPUT`, and `FORGEJO_PATH` (plus `GITHUB_*`
//!   aliases) are read after each step and pushed into later steps' scopes.
//! - **Composite actions are a depth-bounded recursion**, not a separate
//!   engine. Nested steps share the job's scope stack (with the composite
//!   `INPUT_*` layer pushed for their run) and get their own state files.
//!   The composite step's own `env:` / `working-directory` do not propagate to
//!   nested steps, and its `inputs` context is empty (inputs reach nested steps
//!   as `INPUT_*` env only) in this slice.
//! - **Secrets/vars are not injected wholesale.** `FORGEJO_WORKSPACE`, the job
//!   token, and the step state files are set on each step; secrets and vars
//!   are available only to expressions (and secrets only for masking), never
//!   dumped into the step env.
//! - **Process teardown is best-effort.** Unix steps get their own process
//!   group (killed as a group on cancel); Windows steps are assigned a Job
//!   Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) so dropping the handle kills
//!   the whole tree. While a step streams, a shared shutdown flag is polled
//!   every 100 ms; when set, the step tree is killed and the job reports
//!   `Cancelled` instead of `Failure`.
//!
//! # Requirements
//!
//! - `workflowPayload` MUST parse to exactly one job or the job fails.
//! - A step with both `run:` and `uses:` MUST fail the job; a step with neither
//!   MUST be skipped.
//! - Every step MUST run in workflow order; on failure without
//!   `continue-on-error`, later steps MUST NOT run.
//! - A step `if:` that evaluates false MUST skip the step; a bad expression
//!   MUST fail the step, never pass raw `${{ }}` to the shell.
//! - `run`, `shell`, `working-directory`, step `env`, and action `with:` values
//!   MUST be interpolated before use.
//! - After each step (success or `continue-on-error`), `FORGEJO_ENV` /
//!   `FORGEJO_OUTPUT` / `FORGEJO_PATH` MUST be applied to later steps; a hard
//!   failure MUST NOT apply them.
//! - Composite action nesting MUST be bounded by `action::MAX_COMPOSITE_DEPTH`;
//!   exceeding it MUST fail the step.
//! - The job token, when present, MUST be exposed as `FORGEJO_TOKEN` and
//!   `GITHUB_TOKEN` and MUST be masked in every log.
//! - Every log line MUST be masked before local stdout or `UpdateLog`.
//! - The terminal result MUST be reported via `UpdateTask`; reporting failures
//!   MUST be logged to stderr (never panic) and make the process exit nonzero.
//!
//! # Examples
//!
//! ```rust,no_run
//! # use std::path::Path;
//! # use std::sync::atomic::AtomicBool;
//! # use crate::job::run_job;
//! # use crate::protocol::{ProtocolClient, Task};
//! # fn example(task: &Task, client: &ProtocolClient) {
//! let data_dir = Path::new("/var/lib/forgejo-runner-agent");
//! let shutdown = AtomicBool::new(false);
//! // run_job sends UpdateLog/UpdateTask and returns Ok on success.
//! let _ = run_job(task, data_dir, "https://data.forgejo.org", client, &shutdown);
//! # }
//! ```

use std::collections::HashMap;
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use base64::Engine as _;
use serde::Deserialize;

use crate::action::{self, ActionContext, ActionError, ActionOutcome};
use crate::env_scopes::EnvScopes;
use crate::expr::{self, EvalCtx, FunctionRegistry, JobStatus, Value};
use crate::mask::Masker;
use crate::protocol::{ProtocolClient, ResultKind, Task};
use crate::shell::{self, Shell, ShellError, StepProcess};
use crate::step::Step;
use crate::step_state;

/// The workflow fragment for one job: a `jobs:` map the server has already
/// expanded to this job only.
#[derive(Debug, Deserialize)]
struct Workflow {
    jobs: HashMap<String, Job>,
}

/// One job: an ordered list of steps and an optional job-level `env` map.
#[derive(Debug, Deserialize)]
struct Job {
    #[serde(default)]
    steps: Vec<Step>,
    #[serde(default)]
    env: Option<HashMap<String, String>>,
}

/// Errors produced while running a job.
#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("workflow: {0}")]
    Workflow(String),
    #[error("{step}: invalid step: {message}")]
    StepInvalid { step: String, message: String },
    #[error("{step}: action error: {message}")]
    Action { step: String, message: String },
    #[error("{step}: expression error: {message}")]
    Expression { step: String, message: String },
    #[error("{step} failed: {message}")]
    StepFailed { step: String, message: String },
    #[error("step shell: {0}")]
    Shell(#[from] ShellError),
    #[error("job I/O: {0}")]
    Io(#[from] io::Error),
    #[error("failed to report job result to Forgejo")]
    ReportIncomplete,
    #[error("cancelled")]
    Cancelled,
}

/// Immutable context shared by every step in one job execution.
struct JobContext<'a> {
    task: &'a Task,
    token: Option<&'a str>,
    workspace: &'a Path,
    data_dir: &'a Path,
    default_actions_url: &'a str,
    registry: &'a FunctionRegistry,
}

/// Mutable state threaded through the recursive step runner.
struct ExecState {
    scopes: EnvScopes,
    steps_outputs: HashMap<String, HashMap<String, String>>,
    job_has_failed: bool,
    step_counter: usize,
}

/// Run one job to completion and report its result.
///
/// Returns `Ok(())` when every step succeeded (or continued on error) and the
/// terminal result was reported. Returns `Err` on any step failure, a malformed
/// workflow, an action error, or a reporting failure. When `shutdown` is set
/// while a step runs, the step tree is stopped and the job reports `Cancelled`
/// (best-effort) before returning `Err(JobError::Cancelled)`. The terminal
/// `UpdateTask` is always attempted before returning.
pub fn run_job(
    task: &Task,
    data_dir: &Path,
    default_actions_url: &str,
    client: &ProtocolClient,
    shutdown: &AtomicBool,
) -> Result<(), JobError> {
    let token = job_token(task);
    let masker = Masker::new(&task.secrets, token.as_deref());
    let mut stream = LogStream::new(client, masker, task.id);

    let job_result = execute_job(
        task,
        data_dir,
        default_actions_url,
        token.as_deref(),
        shutdown,
        &mut stream,
    );
    stream.finish();

    let result = match &job_result {
        Ok(()) => ResultKind::Success,
        Err(JobError::Cancelled) => ResultKind::Cancelled,
        Err(_) => ResultKind::Failure,
    };
    let reported = client.update_task(task.id, result);
    if let Err(err) = &reported {
        eprintln!("forgejo-runner-agent: update task failed: {err}");
    }

    match job_result {
        Ok(()) if !stream.is_degraded() && reported.is_ok() => Ok(()),
        Ok(()) => Err(JobError::ReportIncomplete),
        Err(err) => Err(err),
    }
}

/// Execute the job's steps, streaming masked logs; returns the job outcome
/// before the terminal `UpdateTask`.
fn execute_job(
    task: &Task,
    data_dir: &Path,
    default_actions_url: &str,
    token: Option<&str>,
    shutdown: &AtomicBool,
    stream: &mut LogStream<'_>,
) -> Result<(), JobError> {
    let yaml = workflow_yaml(&task.workflow_payload)?;
    let workflow = parse_workflow(&yaml)?;
    let job = single_job(&workflow)?;

    let workspace = workspace_dir(data_dir, task.id);
    std::fs::create_dir_all(&workspace)?;
    // Best-effort cleanup of the workspace when this function returns.
    let _guard = WorkspaceGuard {
        path: workspace.clone(),
    };

    // One env scope stack for the whole job: the process baseline, job env, and
    // file env persist across steps; step env and agent pins are (re)built per
    // step. `begin_step` drops only the per-step layers.
    let mut state = ExecState {
        scopes: EnvScopes::with_process_baseline(),
        steps_outputs: HashMap::new(),
        job_has_failed: false,
        step_counter: 0,
    };
    // The function registry is constant for the whole job; only the context
    // tree (env and step outputs) changes per step.
    let registry = FunctionRegistry::builtin();

    // Job-level env is evaluated before any step, with env = process baseline
    // and no step outputs.
    if let Some(job_env) = &job.env {
        let mut resolved = HashMap::new();
        let base = state.scopes.env_for_expr();
        let root = expr_root(task, &base, &state.steps_outputs, token, &workspace);
        let ctx = EvalCtx {
            root: &root,
            registry: &registry,
            status: JobStatus {
                failed: false,
                cancelled: false,
            },
        };
        for (key, value) in job_env {
            resolved.insert(key.clone(), interpolate_field(value, &ctx, "job env")?);
        }
        state.scopes.push_job_env(resolved);
    }

    let ctx = JobContext {
        task,
        token,
        workspace: &workspace,
        data_dir,
        default_actions_url,
        registry: &registry,
    };

    run_steps(&job.steps, &ctx, &mut state, 0, stream, shutdown)
}

/// Run `steps` in order through the recursive step runner.
fn run_steps(
    steps: &[Step],
    ctx: &JobContext<'_>,
    state: &mut ExecState,
    depth: usize,
    stream: &mut LogStream<'_>,
    shutdown: &AtomicBool,
) -> Result<(), JobError> {
    for step in steps {
        run_step(step, ctx, state, depth, stream, shutdown)?;
    }
    Ok(())
}

/// Run one step: classify it, prepare its env and `if:`, then dispatch to the
/// shell path or the action path.
fn run_step(
    step: &Step,
    ctx: &JobContext<'_>,
    state: &mut ExecState,
    depth: usize,
    stream: &mut LogStream<'_>,
    shutdown: &AtomicBool,
) -> Result<(), JobError> {
    let number = state.step_counter;
    state.step_counter += 1;
    let label = step.label(number);

    let run = step.run();
    let uses = step.uses();
    match (run, uses) {
        (Some(_), Some(_)) => {
            return Err(JobError::StepInvalid {
                step: label,
                message: "step declares both run and uses".to_string(),
            });
        }
        (None, None) => return Ok(()),
        _ => {}
    }

    // Start a fresh step scope: drop the previous step's env and pins.
    state.scopes.begin_step();

    // Per-step state file paths, exposed as FORGEJO_* / GITHUB_* pins.
    let (env_file, output_file, path_file) = step_files(ctx.workspace, number);
    state.scopes.push_agent_pins(pins_env(
        ctx.workspace,
        ctx.token,
        &env_file,
        &output_file,
        &path_file,
    ));

    // Resolve the step's own env values (they may reference the base env,
    // secrets, vars, prior step outputs, and earlier step-env keys), then push
    // them as one step layer below the agent pins.
    if let Some(step_env_map) = &step.env {
        let mut resolved = HashMap::new();
        let mut ctx_env = state.scopes.env_for_expr();
        for (key, value) in step_env_map {
            let root = expr_root(ctx.task, &ctx_env, &state.steps_outputs, ctx.token, ctx.workspace);
            let expr_ctx = EvalCtx {
                root: &root,
                registry: ctx.registry,
                status: JobStatus {
                    failed: state.job_has_failed,
                    cancelled: false,
                },
            };
            let resolved_value = interpolate_field(value, &expr_ctx, &label)?;
            resolved.insert(key.clone(), resolved_value.clone());
            ctx_env.insert(key.clone(), resolved_value);
        }
        state.scopes.push_step_env(resolved);
    }

    // Materialize once: this map feeds `if:`/`run`/`shell`/`working-directory`
    // interpolation, action `with:` interpolation, and the spawned step env.
    let env = state.scopes.materialize();
    let root = expr_root(ctx.task, &env, &state.steps_outputs, ctx.token, ctx.workspace);
    let expr_ctx = EvalCtx {
        root: &root,
        registry: ctx.registry,
        status: JobStatus {
            failed: state.job_has_failed,
            cancelled: false,
        },
    };

    if let Some(condition) = step.if_.as_deref() {
        if !eval_if(condition, &expr_ctx, &label)? {
            stream.emit(&format!("Skipping step {label}"));
            return Ok(());
        }
    }

    // Interpolate `with:` inputs for action steps (before the action runs).
    let mut with = HashMap::new();
    if uses.is_some() {
        for (key, value) in &step.with {
            let raw = crate::step::scalar_string(value);
            with.insert(key.clone(), interpolate_field(&raw, &expr_ctx, &label)?);
        }
    }

    if let Some(run_text) = run {
        // --- run: shell step -------------------------------------------------
        let run_interp = interpolate_field(run_text, &expr_ctx, &label)?;
        let shell_alias = match step.shell.as_deref() {
            Some(alias) => Some(interpolate_field(alias, &expr_ctx, &label)?),
            None => None,
        };
        let shell = Shell::from_alias(shell_alias.as_deref())?;
        let cwd = match &step.working_directory {
            Some(dir) => {
                let dir = interpolate_field(dir, &expr_ctx, &label)?;
                ctx.workspace.join(dir)
            }
            None => ctx.workspace.to_path_buf(),
        };

        // Create the state files just before the shell runs.
        std::fs::create_dir_all(env_file.parent().expect("state dir"))?;
        std::fs::write(&env_file, "")?;
        std::fs::write(&output_file, "")?;
        std::fs::write(&path_file, "")?;

        let script = shell::write_script(ctx.workspace, number, shell, &run_interp)?;
        let child = shell::spawn(shell, &script, &cwd, &env)?;

        let status = stream_child(child, shutdown, stream)?;
        if status.success() {
            apply_step_state(
                &env_file,
                &output_file,
                &path_file,
                step.id.as_deref(),
                &mut state.scopes,
                &mut state.steps_outputs,
            );
            return Ok(());
        }

        let code = match status.code() {
            Some(code) => code.to_string(),
            None => "terminated by signal".to_string(),
        };
        if step.continue_on_error == Some(true) {
            state.job_has_failed = true;
            apply_step_state(
                &env_file,
                &output_file,
                &path_file,
                step.id.as_deref(),
                &mut state.scopes,
                &mut state.steps_outputs,
            );
            stream.emit(&format!(
                "[warning] {label} failed with exit code {code}; continuing (continue-on-error)"
            ));
            return Ok(());
        }
        return Err(JobError::StepFailed {
            step: label,
            message: format!("exit code {code}"),
        });
    }

    // --- uses: action step ---------------------------------------------------
    let uses_text = uses.expect("uses present");

    // State files so node/docker actions can write FORGEJO_ENV/OUTPUT/PATH.
    std::fs::create_dir_all(env_file.parent().expect("state dir"))?;
    std::fs::write(&env_file, "")?;
    std::fs::write(&output_file, "")?;
    std::fs::write(&path_file, "")?;

    let action_ctx = ActionContext {
        with: &with,
        env: &env,
        workspace: ctx.workspace,
        data_dir: ctx.data_dir,
        default_actions_url: ctx.default_actions_url,
    };
    // The emit closure borrows `stream`; scope it so `stream` is usable again
    // in the outcome handling below.
    let outcome = {
        let mut emit = |line: &str| stream.emit(line);
        action::run_action(uses_text, &action_ctx, &mut emit, shutdown)
            .map_err(|err| action_error(&label, err))?
    };

    match outcome {
        ActionOutcome::CompositeSteps { steps, input_env } => {
            if action::depth_exceeded(depth) {
                return Err(JobError::Action {
                    step: label,
                    message: format!(
                        "composite action nesting exceeds the maximum depth of {}",
                        action::MAX_COMPOSITE_DEPTH
                    ),
                });
            }
            state.scopes.push_composite_inputs(input_env);
            let result = run_steps(&steps, ctx, state, depth + 1, stream, shutdown);
            state.scopes.pop_composite_inputs();
            result
        }
        ActionOutcome::Executed { success } => {
            if success {
                apply_step_state(
                    &env_file,
                    &output_file,
                    &path_file,
                    step.id.as_deref(),
                    &mut state.scopes,
                    &mut state.steps_outputs,
                );
                Ok(())
            } else if step.continue_on_error == Some(true) {
                state.job_has_failed = true;
                apply_step_state(
                    &env_file,
                    &output_file,
                    &path_file,
                    step.id.as_deref(),
                    &mut state.scopes,
                    &mut state.steps_outputs,
                );
                stream.emit(&format!(
                    "[warning] {label} failed; continuing (continue-on-error)"
                ));
                Ok(())
            } else {
                Err(JobError::StepFailed {
                    step: label,
                    message: "action exited with a non-zero status".to_string(),
                })
            }
        }
    }
}

/// Map an [`ActionError`] to a [`JobError`]; cancellation is preserved.
fn action_error(step: &str, err: ActionError) -> JobError {
    if matches!(err, ActionError::Cancelled) {
        JobError::Cancelled
    } else {
        JobError::Action {
            step: step.to_string(),
            message: err.to_string(),
        }
    }
}

/// Build the agent-pins map for one step: `FORGEJO_WORKSPACE`, the job token,
/// and this step's `FORGEJO_*` / `GITHUB_*` state file paths.
///
/// These are the highest env layer: they override step env on key conflict.
fn pins_env(
    workspace: &Path,
    token: Option<&str>,
    env_file: &Path,
    output_file: &Path,
    path_file: &Path,
) -> HashMap<String, String> {
    let env_path = env_file.display().to_string();
    let output_path = output_file.display().to_string();
    let path_path = path_file.display().to_string();

    let mut pins = HashMap::new();
    pins.insert(
        "FORGEJO_WORKSPACE".to_string(),
        workspace.display().to_string(),
    );
    if let Some(token) = token {
        pins.insert("FORGEJO_TOKEN".to_string(), token.to_string());
        pins.insert("GITHUB_TOKEN".to_string(), token.to_string());
    }
    for (key, value) in [
        ("FORGEJO_ENV", env_path.as_str()),
        ("GITHUB_ENV", env_path.as_str()),
        ("FORGEJO_OUTPUT", output_path.as_str()),
        ("GITHUB_OUTPUT", output_path.as_str()),
        ("FORGEJO_PATH", path_path.as_str()),
        ("GITHUB_PATH", path_path.as_str()),
    ] {
        pins.insert(key.to_string(), value.to_string());
    }
    pins
}

/// Build the context tree root for one evaluation from the task and job state.
///
/// `needs`/`matrix`/`inputs` are not yet present on the task, so they default
/// to empty maps until the expression engine reads them.
fn expr_root(
    task: &Task,
    env: &HashMap<String, String>,
    steps_outputs: &HashMap<String, HashMap<String, String>>,
    token: Option<&str>,
    workspace: &Path,
) -> Value {
    expr::build_context(
        env,
        &task.secrets,
        &task.vars,
        steps_outputs,
        token,
        workspace,
        None,
        None,
        None,
    )
}

/// Interpolate one field value, mapping expression errors to `JobError`.
fn interpolate_field(value: &str, ctx: &EvalCtx<'_>, step: &str) -> Result<String, JobError> {
    expr::interpolate(value, ctx).map_err(|err| JobError::Expression {
        step: step.to_string(),
        message: err.to_string(),
    })
}

/// Evaluate a step `if:` condition, mapping expression errors to `JobError`.
fn eval_if(condition: &str, ctx: &EvalCtx<'_>, step: &str) -> Result<bool, JobError> {
    expr::eval_bool(condition, ctx).map_err(|err| JobError::Expression {
        step: step.to_string(),
        message: err.to_string(),
    })
}

/// The per-step state files under the workspace `.agent-env/` directory.
fn step_files(workspace: &Path, number: usize) -> (PathBuf, PathBuf, PathBuf) {
    let dir = workspace.join(".agent-env");
    (
        dir.join(format!("step-{number}.env")),
        dir.join(format!("step-{number}.output")),
        dir.join(format!("step-{number}.path")),
    )
}

/// Read the step's state files and fold them into the running job state.
///
/// `FORGEJO_ENV` entries merge into the file-env scope for later steps;
/// `FORGEJO_PATH` entries are prepended to later steps' `PATH`; `FORGEJO_OUTPUT`
/// entries are stored under `steps_outputs[step_id]` when the step has an `id`.
fn apply_step_state(
    env_file: &Path,
    output_file: &Path,
    path_file: &Path,
    step_id: Option<&str>,
    scopes: &mut EnvScopes,
    steps_outputs: &mut HashMap<String, HashMap<String, String>>,
) {
    if let Ok(contents) = std::fs::read_to_string(env_file) {
        let entries = step_state::parse_env_output(&contents);
        if !entries.is_empty() {
            scopes.push_file_env(entries.into_iter().collect());
        }
    }
    if let Ok(contents) = std::fs::read_to_string(path_file) {
        scopes.push_path_prepends(
            step_state::parse_path_file(&contents)
                .into_iter()
                .map(PathBuf::from),
        );
    }
    if let Some(id) = step_id {
        if let Ok(contents) = std::fs::read_to_string(output_file) {
            let outputs = step_state::parse_env_output(&contents);
            if !outputs.is_empty() {
                steps_outputs
                    .entry(id.to_string())
                    .or_default()
                    .extend(outputs);
            }
        }
    }
}

/// Resolve the job token from the task `context` (`forgejo.token` /
/// `github.token` / `token`) or, failing that, the `FORGEJO_TOKEN` /
/// `GITHUB_TOKEN` secrets keys.
fn job_token(task: &Task) -> Option<String> {
    if let Some(context) = &task.context {
        for key in ["forgejo", "github"] {
            if let Some(token) = context
                .get(key)
                .and_then(serde_json::Value::as_object)
                .and_then(|obj| obj.get("token"))
                .and_then(serde_json::Value::as_str)
            {
                if !token.is_empty() {
                    return Some(token.to_string());
                }
            }
        }
        if let Some(token) = context.get("token").and_then(serde_json::Value::as_str) {
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    for key in ["FORGEJO_TOKEN", "GITHUB_TOKEN"] {
        if let Some(token) = task.secrets.get(key) {
            if !token.is_empty() {
                return Some(token.clone());
            }
        }
    }
    None
}

/// Resolve `workflowPayload` to the workflow YAML text.
///
/// The server may send the YAML as a UTF-8 string (containing `jobs:`) or as a
/// base64-encoded string of that YAML. Base64 cannot contain `:` so the
/// `jobs:` check is an unambiguous discriminator. A JSON object payload is an
/// error.
fn workflow_yaml(payload: &Option<serde_json::Value>) -> Result<String, JobError> {
    let value = payload
        .as_ref()
        .ok_or_else(|| JobError::Workflow("missing workflowPayload".to_string()))?;
    match value {
        serde_json::Value::String(text) => {
            if text.contains("jobs:") {
                Ok(text.clone())
            } else {
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(text.as_bytes())
                    .map_err(|_| {
                        JobError::Workflow(
                            "workflowPayload is neither YAML nor valid base64".to_string(),
                        )
                    })?;
                String::from_utf8(decoded).map_err(|_| {
                    JobError::Workflow("base64 workflowPayload is not UTF-8".to_string())
                })
            }
        }
        serde_json::Value::Object(_) => Err(JobError::Workflow(
            "workflowPayload is a JSON object; expected a YAML or base64 string".to_string(),
        )),
        _ => Err(JobError::Workflow(
            "workflowPayload has an unexpected JSON type; expected a string".to_string(),
        )),
    }
}

/// Parse the workflow YAML into a `Workflow`.
fn parse_workflow(yaml: &str) -> Result<Workflow, JobError> {
    serde_yaml::from_str(yaml)
        .map_err(|err| JobError::Workflow(format!("invalid workflow YAML: {err}")))
}

/// Require exactly one job in the workflow.
fn single_job(workflow: &Workflow) -> Result<&Job, JobError> {
    let count = workflow.jobs.len();
    if count != 1 {
        return Err(JobError::Workflow(format!(
            "expected exactly one job in workflowPayload, found {count}"
        )));
    }
    Ok(workflow.jobs.values().next().expect("exactly one job"))
}

/// The per-task workspace directory.
fn workspace_dir(data_dir: &Path, task_id: i64) -> PathBuf {
    data_dir.join("workspaces").join(format!("task-{task_id}"))
}

/// The current time as an RFC 3339 UTC string with second precision.
fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Streams masked log lines to local stdout and, while healthy, to Forgejo.
struct LogStream<'a> {
    client: &'a ProtocolClient,
    masker: Masker,
    task_id: i64,
    index: i64,
    degraded: bool,
}

impl<'a> LogStream<'a> {
    fn new(client: &'a ProtocolClient, masker: Masker, task_id: i64) -> Self {
        Self {
            client,
            masker,
            task_id,
            index: 0,
            degraded: false,
        }
    }

    /// Mask and emit one line. A `UpdateLog` failure degrades the stream to
    /// local-only for the rest of the job (logged once to stderr, no panic).
    fn emit(&mut self, line: &str) {
        let masked = self.masker.mask(line);
        println!("{masked}");
        if self.degraded {
            return;
        }
        let rows = vec![(now_rfc3339(), masked)];
        match self.client.update_log(self.task_id, self.index, &rows, false) {
            Ok(_ack) => self.index += 1,
            Err(err) => {
                eprintln!("forgejo-runner-agent: update log failed: {err}");
                self.degraded = true;
            }
        }
    }

    /// Signal the end of the log stream. No-op once degraded.
    fn finish(&mut self) {
        if self.degraded {
            return;
        }
        if let Err(err) = self.client.update_log(self.task_id, self.index, &[], true) {
            eprintln!("forgejo-runner-agent: update log (final) failed: {err}");
            self.degraded = true;
        }
    }

    fn is_degraded(&self) -> bool {
        self.degraded
    }
}

/// How often the shutdown flag is checked while a step streams no output.
const SHUTDOWN_POLL: Duration = Duration::from_millis(100);

/// Whether a shutdown signal has been requested and the running step should
/// abort. Factored out so the flag read is testable without real signals.
fn should_abort(shutdown: &AtomicBool) -> bool {
    shutdown.load(Ordering::SeqCst)
}

/// Read a child's merged stdout/stderr, mask and stream every line, and wait
/// for the child to exit.
///
/// Between lines (including when the step is quiet), `shutdown` is polled every
/// `SHUTDOWN_POLL`. When set, the step's process tree is killed and this returns
/// `Err(JobError::Cancelled)` so the caller reports `Cancelled` to Forgejo.
fn stream_child(
    mut child: StepProcess,
    shutdown: &AtomicBool,
    stream: &mut LogStream<'_>,
) -> Result<ExitStatus, JobError> {
    let stdout = child
        .take_stdout()
        .ok_or_else(|| JobError::Io(io::Error::other("child stdout is not piped")))?;
    let stderr = child
        .take_stderr()
        .ok_or_else(|| JobError::Io(io::Error::other("child stderr is not piped")))?;

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let tx_out = tx.clone();
    let out_thread = std::thread::spawn(move || pump(stdout, tx_out));
    let err_thread = std::thread::spawn(move || pump(stderr, tx));

    loop {
        match rx.recv_timeout(SHUTDOWN_POLL) {
            Ok(line) => {
                let text = String::from_utf8_lossy(&line);
                stream.emit(text.as_ref());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if should_abort(shutdown) {
                    // Stop the step tree and reap the root; the caller reports
                    // Cancelled. The pump threads are detached: the process is
                    // about to exit, and the closed pipes end them anyway.
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(JobError::Cancelled);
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
fn pump<R: Read>(reader: R, tx: mpsc::Sender<Vec<u8>>) {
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

/// Removes the workspace directory best-effort on drop.
struct WorkspaceGuard {
    path: PathBuf,
}

impl Drop for WorkspaceGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO_RUN_STEPS: &str = "name: ci\njobs:\n  build:\n    steps:\n      - name: first\n        run: echo one\n      - name: second\n        run: echo two\n";

    /// A unique temp directory for a test, isolated from parallel tests.
    fn temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "forgejo-runner-agent-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn parses_one_job_with_two_run_steps() {
        let workflow = parse_workflow(TWO_RUN_STEPS).expect("parse");
        let job = single_job(&workflow).expect("one job");
        assert_eq!(job.steps.len(), 2);
        assert_eq!(job.steps[0].name.as_deref(), Some("first"));
        assert_eq!(job.steps[0].run(), Some("echo one"));
        assert_eq!(job.steps[1].run(), Some("echo two"));
    }

    #[test]
    fn rejects_more_than_one_job() {
        let workflow =
            parse_workflow("jobs:\n  a:\n    steps: []\n  b:\n    steps: []\n").expect("parse");
        assert!(matches!(single_job(&workflow), Err(JobError::Workflow(_))));
    }

    #[test]
    fn parses_uses_step_with_with_inputs() {
        let workflow = parse_workflow(
            "jobs:\n  build:\n    steps:\n      - uses: actions/checkout@v4\n        with:\n          fetch-depth: 0\n",
        )
        .expect("parse");
        let job = single_job(&workflow).expect("one job");
        assert_eq!(job.steps[0].uses(), Some("actions/checkout@v4"));
        assert_eq!(job.steps[0].run(), None);
        assert_eq!(
            crate::step::scalar_string(&job.steps[0].with["fetch-depth"]),
            "0"
        );
    }

    #[test]
    fn decodes_base64_workflow_payload() {
        let encoded = base64::engine::general_purpose::STANDARD.encode(TWO_RUN_STEPS);
        let payload = Some(serde_json::Value::String(encoded));
        assert_eq!(workflow_yaml(&payload).expect("decode"), TWO_RUN_STEPS);
    }

    #[test]
    fn passes_through_yaml_string_payload() {
        let payload = Some(serde_json::Value::String(TWO_RUN_STEPS.to_string()));
        assert_eq!(workflow_yaml(&payload).expect("yaml"), TWO_RUN_STEPS);
    }

    #[test]
    fn rejects_object_payload() {
        let payload = Some(serde_json::json!({"jobs": {}}));
        assert!(matches!(workflow_yaml(&payload), Err(JobError::Workflow(_))));
    }

    #[test]
    fn parses_step_id_env_and_if() {
        let yaml = "jobs:\n  build:\n    steps:\n      - id: setup\n        if: ${{ env.READY == 'true' }}\n        run: echo hi\n        env:\n          MODE: prod\n          COUNT: \"3\"\n";
        let workflow = parse_workflow(yaml).expect("parse");
        let job = single_job(&workflow).expect("one job");
        let step = &job.steps[0];
        assert_eq!(step.id.as_deref(), Some("setup"));
        assert_eq!(step.if_.as_deref(), Some("${{ env.READY == 'true' }}"));
        let env = step.env.as_ref().expect("env");
        assert_eq!(env.get("MODE").map(String::as_str), Some("prod"));
        assert_eq!(env.get("COUNT").map(String::as_str), Some("3"));
    }

    #[test]
    fn parses_job_level_env() {
        let yaml = "jobs:\n  build:\n    env:\n      MODE: prod\n      COUNT: \"3\"\n    steps:\n      - run: echo hi\n";
        let workflow = parse_workflow(yaml).expect("parse");
        let job = single_job(&workflow).expect("one job");
        let env = job.env.as_ref().expect("job env");
        assert_eq!(env.get("MODE").map(String::as_str), Some("prod"));
        assert_eq!(env.get("COUNT").map(String::as_str), Some("3"));
    }

    #[test]
    fn applies_between_step_state_files() {
        let dir = temp_dir("state");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let env_file = dir.join("step.env");
        let output_file = dir.join("step.output");
        let path_file = dir.join("step.path");
        std::fs::write(&env_file, "FOO=bar\nMULTI<<EOF\nline1\nline2\nEOF\n").expect("write env");
        std::fs::write(&output_file, "answer=42\n").expect("write output");
        std::fs::write(&path_file, "/opt/bin\n/usr/local/bin\n").expect("write path");

        let mut scopes = EnvScopes::new();
        // A pre-existing path entry, as earlier steps would have pushed.
        scopes.push_path_prepends([PathBuf::from("/base")]);
        let mut steps_outputs = HashMap::new();

        apply_step_state(
            &env_file,
            &output_file,
            &path_file,
            Some("build"),
            &mut scopes,
            &mut steps_outputs,
        );

        let env = scopes.materialize();
        assert_eq!(env.get("FOO").map(String::as_str), Some("bar"));
        assert_eq!(
            env.get("MULTI").map(String::as_str),
            Some("line1\nline2")
        );
        let sep = if cfg!(windows) { ";" } else { ":" };
        assert_eq!(
            env.get("PATH").map(String::as_str),
            Some(format!("/usr/local/bin{sep}/opt/bin{sep}/base").as_str())
        );
        let outputs = steps_outputs.get("build").expect("outputs recorded");
        assert_eq!(outputs.get("answer").map(String::as_str), Some("42"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn output_not_recorded_without_step_id() {
        let dir = temp_dir("output");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let env_file = dir.join("step.env");
        let output_file = dir.join("step.output");
        let path_file = dir.join("step.path");
        std::fs::write(&output_file, "answer=42\n").expect("write output");

        let mut scopes = EnvScopes::new();
        let mut steps_outputs = HashMap::new();

        apply_step_state(
            &env_file,
            &output_file,
            &path_file,
            None,
            &mut scopes,
            &mut steps_outputs,
        );

        assert!(steps_outputs.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pins_env_sets_workspace_token_and_state_files() {
        let dir = temp_dir("pins");
        let env_file = dir.join("step.env");
        let output_file = dir.join("step.output");
        let path_file = dir.join("step.path");
        let env_path = env_file.display().to_string();
        let output_path = output_file.display().to_string();
        let path_path = path_file.display().to_string();

        let pins = pins_env(Path::new("/ws"), Some("tok"), &env_file, &output_file, &path_file);
        assert_eq!(
            pins.get("FORGEJO_WORKSPACE").map(String::as_str),
            Some("/ws")
        );
        assert_eq!(pins.get("FORGEJO_TOKEN").map(String::as_str), Some("tok"));
        assert_eq!(pins.get("GITHUB_TOKEN").map(String::as_str), Some("tok"));
        assert_eq!(pins.get("FORGEJO_ENV").map(String::as_str), Some(env_path.as_str()));
        assert_eq!(pins.get("GITHUB_ENV").map(String::as_str), Some(env_path.as_str()));
        assert_eq!(
            pins.get("FORGEJO_OUTPUT").map(String::as_str),
            Some(output_path.as_str())
        );
        assert_eq!(
            pins.get("GITHUB_OUTPUT").map(String::as_str),
            Some(output_path.as_str())
        );
        assert_eq!(pins.get("FORGEJO_PATH").map(String::as_str), Some(path_path.as_str()));
        assert_eq!(pins.get("GITHUB_PATH").map(String::as_str), Some(path_path.as_str()));
    }

    #[test]
    fn should_abort_reads_shutdown_flag() {
        let flag = AtomicBool::new(false);
        assert!(!should_abort(&flag));
        flag.store(true, Ordering::SeqCst);
        assert!(should_abort(&flag));
    }

    #[test]
    fn action_error_preserves_cancellation() {
        assert!(matches!(
            action_error("s", ActionError::Cancelled),
            JobError::Cancelled
        ));
        assert!(matches!(
            action_error("s", ActionError::NodeMissing),
            JobError::Action { .. }
        ));
    }

    /// Spawn a long-running step, set the shutdown flag, and assert the stream
    /// stops the step tree and returns `Cancelled` instead of waiting for the
    /// step to finish.
    #[cfg(unix)]
    #[test]
    fn stream_child_aborts_when_flag_set() {
        let dir = temp_dir("abort");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let shell_kind = crate::shell::Shell::from_alias(Some("sh")).expect("sh shell");
        let script =
            crate::shell::write_script(&dir, 1, shell_kind, "sleep 60").expect("write script");
        let child =
            crate::shell::spawn(shell_kind, &script, &dir, &HashMap::new()).expect("spawn");

        // A client bound to an unreachable address is fine: the aborted step
        // emits no lines, so no `UpdateLog` request is ever sent.
        let client =
            ProtocolClient::new("http://127.0.0.1:1", "uuid".to_string(), "token".to_string())
                .expect("client");
        let mut stream = LogStream::new(&client, Masker::new(&HashMap::new(), None), 1);

        let shutdown = AtomicBool::new(true);
        let result = stream_child(child, &shutdown, &mut stream);
        assert!(matches!(result, Err(JobError::Cancelled)));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
