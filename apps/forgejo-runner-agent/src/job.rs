//! Job execution: parse a task's workflow, run its `run:` steps, report logs.
//!
//! # Purpose
//!
//! This module owns turning an assigned runner-protocol `Task` into one job
//! execution on the host: parse the per-job workflow, build the workspace,
//! run every `run:` step in order through its own shell, stream masked logs to
//! Forgejo and local stdout, and report the terminal result. It is the only
//! place that reads `workflowPayload`, constructs the workspace, and drives the
//! `UpdateLog` / `UpdateTask` reporting calls.
//!
//! # Design
//!
//! `run_job` is the entry point. It extracts the job token from the task
//! `context` (or `secrets`), builds a `Masker`, and runs the job through a
//! `LogStream` that masks and streams every line. Execution parses the payload
//! into exactly one job (more than one is an error), creates the workspace at
//! `<data_dir>/workspaces/task-<id>/`, and, per step, rejects `uses:` action
//! steps, resolves the shell, writes the script under `.agent-scripts/`, and
//! spawns the interpreter with stdout and stderr merged into one masked log
//! stream. A nonzero step exit fails the job unless the step sets
//! `continue-on-error`. The workspace is removed best-effort on completion.
//!
//! # Scoped simplifications (this slice)
//!
//! - **Expressions are not evaluated.** `run:` text is passed through literal;
//!   `${{ }}` is deferred to the expression engine. Fields other than `run`,
//!   `shell`, `working-directory`, and `continue-on-error` are ignored.
//! - **`workflowPayload` is accepted in both server forms.** The YAML string is
//!   used directly when it contains `jobs:`; otherwise it is treated as
//!   base64 (base64 cannot contain `:`), decoded, and then parsed. A JSON
//!   object payload is an error.
//! - **Between-step state is deferred.** `FORGEJO_ENV` / `FORGEJO_OUTPUT` /
//!   `FORGEJO_PATH` are not read or applied yet; steps do not share env.
//! - **Secrets/vars are not injected wholesale.** Only `FORGEJO_WORKSPACE`,
//!   `FORGEJO_TOKEN`, and `GITHUB_TOKEN` are set on each step; the task maps
//!   are used solely for masking (secrets) and never dumped into the env.
//! - **Process teardown is best-effort.** Unix steps get their own process
//!   group for a future cancel/stop; Windows Job Object teardown is deferred.
//!
//! # Requirements
//!
//! - `workflowPayload` MUST parse to exactly one job or the job fails.
//! - A step with `uses:` MUST fail the job; `uses:` action steps are
//!   unsupported.
//! - Every `run:` step MUST run in workflow order; on failure without
//!   `continue-on-error`, later steps MUST NOT run.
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
//! # use crate::job::run_job;
//! # use crate::protocol::{ProtocolClient, Task};
//! # fn example(task: &Task, client: &ProtocolClient) {
//! let data_dir = Path::new("/var/lib/forgejo-runner-agent");
//! // run_job sends UpdateLog/UpdateTask and returns Ok on success.
//! let _ = run_job(task, data_dir, client);
//! # }
//! ```

use std::collections::HashMap;
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus};
use std::sync::mpsc;

use base64::Engine as _;
use serde::Deserialize;

use crate::mask::Masker;
use crate::protocol::{ProtocolClient, ResultKind, Task};
use crate::shell::{self, Shell, ShellError};

/// The workflow fragment for one job: a `jobs:` map the server has already
/// expanded to this job only.
#[derive(Debug, Deserialize)]
struct Workflow {
    jobs: HashMap<String, Job>,
}

/// One job: an ordered list of steps.
#[derive(Debug, Deserialize)]
struct Job {
    #[serde(default)]
    steps: Vec<Step>,
}

/// One workflow step. Only the fields this slice honors are declared; unknown
/// fields are ignored so the server can add fields without breaking the agent.
#[derive(Debug, Deserialize)]
struct Step {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    run: Option<String>,
    #[serde(default)]
    uses: Option<String>,
    #[serde(default, rename = "continue-on-error")]
    continue_on_error: Option<bool>,
    #[serde(default)]
    shell: Option<String>,
    #[serde(default, rename = "working-directory")]
    working_directory: Option<String>,
}

impl Step {
    /// Whether this step declares an action (`uses:`), which is unsupported.
    fn is_action(&self) -> bool {
        self.uses
            .as_deref()
            .is_some_and(|uses| !uses.trim().is_empty())
    }

    /// A human label for this step: its name, or a positional fallback.
    fn label(&self, number: usize) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| format!("step {number}"))
    }
}

/// Errors produced while running a job.
#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("workflow: {0}")]
    Workflow(String),
    #[error("action step is not supported: {0}")]
    ActionStep(String),
    #[error("{step} failed: {message}")]
    StepFailed { step: String, message: String },
    #[error("step shell: {0}")]
    Shell(#[from] ShellError),
    #[error("job I/O: {0}")]
    Io(#[from] io::Error),
    #[error("failed to report job result to Forgejo")]
    ReportIncomplete,
}

/// Run one job to completion and report its result.
///
/// Returns `Ok(())` when every step succeeded (or continued on error) and the
/// terminal result was reported. Returns `Err` on any step failure, an action
/// step, a malformed workflow, or a reporting failure. The terminal
/// `UpdateTask` is always attempted before returning.
pub fn run_job(task: &Task, data_dir: &Path, client: &ProtocolClient) -> Result<(), JobError> {
    let token = job_token(task);
    let masker = Masker::new(&task.secrets, token.as_deref());
    let mut stream = LogStream::new(client, masker, task.id);

    let job_result = execute_job(task, data_dir, token.as_deref(), &mut stream);
    stream.finish();

    let result = if job_result.is_ok() {
        ResultKind::Success
    } else {
        ResultKind::Failure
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
    token: Option<&str>,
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

    for (index, step) in job.steps.iter().enumerate() {
        let number = index + 1;
        let label = step.label(number);

        if step.is_action() {
            return Err(JobError::ActionStep(label));
        }
        let Some(run) = step.run.as_deref() else {
            continue;
        };
        if run.trim().is_empty() {
            continue;
        }

        let shell = Shell::from_alias(step.shell.as_deref())?;
        let cwd = match &step.working_directory {
            Some(dir) => workspace.join(dir),
            None => workspace.clone(),
        };
        let script = shell::write_script(&workspace, number, shell, run)?;
        let child = shell::spawn(shell, &script, &cwd, &workspace, token)?;

        let status = stream_child(child, stream)?;
        if status.success() {
            continue;
        }

        let code = match status.code() {
            Some(code) => code.to_string(),
            None => "terminated by signal".to_string(),
        };
        if step.continue_on_error == Some(true) {
            stream.emit(&format!(
                "[warning] {label} failed with exit code {code}; continuing (continue-on-error)"
            ));
            continue;
        }
        return Err(JobError::StepFailed {
            step: label,
            message: format!("exit code {code}"),
        });
    }
    Ok(())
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

/// Read a child's merged stdout/stderr, mask and stream every line, and wait
/// for the child to exit.
fn stream_child(mut child: Child, stream: &mut LogStream<'_>) -> Result<ExitStatus, JobError> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| JobError::Io(io::Error::other("child stdout is not piped")))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| JobError::Io(io::Error::other("child stderr is not piped")))?;

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let tx_out = tx.clone();
    let out_thread = std::thread::spawn(move || pump(stdout, tx_out));
    let err_thread = std::thread::spawn(move || pump(stderr, tx));

    for line in rx {
        let text = String::from_utf8_lossy(&line);
        stream.emit(text.as_ref());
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

    #[test]
    fn parses_one_job_with_two_run_steps() {
        let workflow = parse_workflow(TWO_RUN_STEPS).expect("parse");
        let job = single_job(&workflow).expect("one job");
        assert_eq!(job.steps.len(), 2);
        assert_eq!(job.steps[0].name.as_deref(), Some("first"));
        assert_eq!(job.steps[0].run.as_deref(), Some("echo one"));
        assert_eq!(job.steps[1].run.as_deref(), Some("echo two"));
    }

    #[test]
    fn rejects_more_than_one_job() {
        let workflow =
            parse_workflow("jobs:\n  a:\n    steps: []\n  b:\n    steps: []\n").expect("parse");
        assert!(matches!(single_job(&workflow), Err(JobError::Workflow(_))));
    }

    #[test]
    fn detects_action_step() {
        let workflow =
            parse_workflow("jobs:\n  build:\n    steps:\n      - uses: actions/checkout@v4\n")
                .expect("parse");
        let job = single_job(&workflow).expect("one job");
        assert!(job.steps[0].is_action());
    }

    #[test]
    fn run_step_is_not_an_action() {
        let workflow =
            parse_workflow("jobs:\n  build:\n    steps:\n      - run: echo hi\n").expect("parse");
        let job = single_job(&workflow).expect("one job");
        assert!(!job.steps[0].is_action());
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
}
