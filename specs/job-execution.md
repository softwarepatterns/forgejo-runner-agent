# Job execution

## What

How `forgejo-runner-agent` claims a Forgejo Actions job and runs its **run
steps** on the trusted host: poll loop, capacity, shells, logs, results, and
between-step state.

## Why

Forgejo assigns one job per task. Run steps need ordered shells, clear exit
status, cancel boundaries, and the standard env/output/path handoff without one
long-lived shell for the whole job.

## Where

Every job the agent claims and executes.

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
  Windows Job Object so stop and cancel target that tree. This is process
  control, not multi-tenant job isolation.

Expression evaluation for step fields is owned by the expressions specification.

## Requirements

**Poll and claim loop.** The process MUST declare its labels and poll for tasks
per the selected mode (one-job or continuous; see process model). WHEN a task is
assigned, it MUST execute that job and report results before further poll
behavior required by the mode.

**Capacity one.** WHILE one job is running, the process MUST NOT claim another
task for that install.

**Run steps only.** The agent MUST run every `run:` step in the job. WHEN the
job contains a `uses:` action step, the agent MUST fail that step or the job.
Action steps are unsupported.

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
agent MUST expose it to run steps as `FORGEJO_TOKEN` (and `GITHUB_TOKEN` where
Actions compatibility requires that alias). The agent MUST NOT treat
install-time registration credentials as `FORGEJO_TOKEN`.

**Logs and status.** WHILE a step runs, the agent MUST stream log lines to
Forgejo and to local stdio with secret masking per the secrets-and-variables
specification. It MUST report step start, step completion, and the final job
result over the runner protocol.

**Step stop.** WHEN a step is cancelled or times out, the agent MUST stop that
step’s process tree (process group or Job Object), not only the root shell PID.

**Host OS account.** The process MAY run as a dedicated OS user or as an
interactive user when host-local material (for example signing keys in a user
session) requires it. That OS account is not Forgejo runner authentication
(see authentication specification).

## Consequences

Workflows for this agent use `run:` steps and labels that match the install.
Authors who need `uses: actions/checkout` must use equivalent `run:` steps (for
example `git clone`) or a different runner product. Capacity one limits the
process to one job at a time; it is not isolation from another install on
another VM.

## Alternatives

None.

## Open Questions

None.
