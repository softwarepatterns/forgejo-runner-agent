# Job execution

## What

How `forgejo-runner-agent` claims a Forgejo Actions job and runs its **run
steps** on the trusted host: poll loop, capacity, shells, logs, results, and
between-step state.

## Why

Forgejo assigns one job per task. Run steps need ordered shells, clear exit
status, cancel boundaries, and the standard env/output/path handoff without one
long-lived shell.

## Where

Every job the agent service claims and executes.

## Mental Model

- **Task** — runner-protocol payload for one job attempt (workflow fragment for
  this job, context, secrets including job token, variables, needs outputs).
- **Workspace** — job working directory on the host (`FORGEJO_WORKSPACE`);
  shared by all run steps of that job.
- **Run step** — step defined with `run:` (and optional `shell`,
  `working-directory`, `env`, `if`, `continue-on-error`, `timeout-minutes`,
  `id`).
- **Step command files** — `FORGEJO_ENV`, `FORGEJO_OUTPUT`, `FORGEJO_PATH` for
  the current step; the agent reads them after the shell exits.
- **Process tree** — each step’s shell in its own process group (Unix) or
  Windows Job Object so stop/cancel targets that tree—not job sandboxing across
  tenants.

Expression evaluation for step fields is owned by the expressions specification.

## Requirements

**Poll and claim loop.** The service MUST declare its labels, poll for tasks,
and WHEN a task is assigned, execute that job and report results before idle
polling resumes.

**Capacity one.** WHILE one job is running, the service MUST NOT claim another
task for that install.

**Run steps only.** The agent MUST run every `run:` step in the job. WHEN the
job contains a `uses:` action step, the agent MUST fail that step or job
without claiming partial success as a full Actions runner—action steps are
unsupported.

**Ordered run steps.** Run steps MUST run in workflow order. WHEN a run step
fails and `continue-on-error` is not set, later run steps MUST NOT run.

**Shell per run step.** For each run step the agent MUST write the script (after
expression interpolation), start the configured or default shell as a new
process without requiring interactive stdin, capture stdout and stderr as one
log stream, and treat process exit status as the step result.

**Default shells.** WHEN step and job omit `shell`, on Windows prefer `pwsh`
when available otherwise `powershell`; on Unix prefer `bash` when available
otherwise `sh`.

**Between-step state.** AFTER each run step, the agent MUST apply `FORGEJO_ENV`,
`FORGEJO_PATH`, and `FORGEJO_OUTPUT` to later step environments and the `steps`
context. Workspace files remain on disk. Shell-local state not written to those
files MUST NOT be assumed to survive.

**Job token in step env.** WHEN the task includes the automatic job token, the
agent MUST expose it to run steps as `FORGEJO_TOKEN` (and the usual
`GITHUB_TOKEN` alias where Actions compatibility expects it). The agent MUST NOT
treat install-time registration credentials as `FORGEJO_TOKEN`.

**Logs and status.** WHILE a step runs, the agent MUST stream log lines to
Forgejo and mask known secret values from the task. It MUST report step start,
step completion, and the final job result over the runner protocol.

**Step stop.** WHEN a step is cancelled or times out, the agent MUST stop that
step’s process tree (process group or Job Object), not only the root shell PID.

**Laptop identity.** On interactive laptop installs, the service runs as the
logged-in user so user-session signing material remains reachable.

## Consequences

Workflows for this agent are written with `run:` steps and labels that match the
install. Authors who need `uses: actions/checkout` must replace that with run
steps (for example `git clone`) or run on a different runner product. Capacity
one keeps one job’s processes on the machine at a time; it is not isolation
from a second install on another VM.

## Alternatives

None.

## Open Questions

None.
