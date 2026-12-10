# Job execution

## What

How `forgejo-runner-agent` claims a job and runs its steps on the trusted host:
poll loop, capacity, **env scopes**, shells, action steps, logs, results, and
between-step files.

## Why

Forgejo assigns one job per task. Steps need ordered execution, a simple env
model, cancel boundaries, and standard env/output/path handoff without one
long-lived shell for the whole job.

## Where

Every job the agent claims and executes.

## Mental Model

- **Task** — runner-protocol payload for one job attempt.
- **Workspace** — job working directory on the host (`FORGEJO_WORKSPACE`).
- **Run step** — step with `run:` (optional `shell`, `working-directory`, `env`,
  `if`, `continue-on-error`, `timeout-minutes`, `id`).
- **Action step** — step with `uses:` (and optional `with`, `env`, `if`, …).
- **Env scopes** — ordered layers of key/value maps. Later layers override
  earlier keys. Materialize once per step into the process environment.
- **Scope order (low → high)** —
  1. process baseline (host process environment as the starting point),
  2. job `env` (after expression evaluation),
  3. step `env` (after expression evaluation),
  4. file env accumulated from prior steps’ `FORGEJO_ENV`,
  5. path prepends from prior steps’ `FORGEJO_PATH` (applied to `PATH` at
     materialize),
  6. agent pins (`FORGEJO_WORKSPACE`, `FORGEJO_TOKEN` / `GITHUB_TOKEN`, paths to
     this step’s `FORGEJO_ENV` / `FORGEJO_OUTPUT` / `FORGEJO_PATH` files and
     `GITHUB_*` aliases).
- **Step command files** — per-step `FORGEJO_ENV`, `FORGEJO_OUTPUT`,
  `FORGEJO_PATH`; read after the step exits; feed scopes and the context tree
  (`steps.<id>.outputs`).
- **Process tree** — each step’s process group (Unix) or Windows Job Object for
  stop/cancel.
- **Context tree** — expression data for this step (includes materialized env
  under `env`).

## Requirements

**Poll and claim loop.** The process MUST declare its labels and poll for tasks
per the selected mode (one-job or continuous). WHEN a task is assigned, it MUST
execute that job and report results before further poll behavior required by the
mode.

**Capacity one.** WHILE one job is running, the process MUST NOT claim another
task for that install.

**Ordered steps.** Steps MUST run in workflow order. WHEN a step fails and
`continue-on-error` is not set, later steps MUST NOT run.

**Env scopes.** Environment for each step MUST be produced by materializing the
env scope stack in the order above. Job-level `env` MUST be a scope layer
evaluated before steps (expressions without `steps.*` outputs). Step `env` MUST
override job env on key conflict. Secrets MUST NOT be bulk-copied into env;
they enter only via expressions or the job-token pin rules.

**Between-step files.** AFTER each step that should contribute state (success, or
failure with `continue-on-error`), the agent MUST parse `FORGEJO_ENV` and
`FORGEJO_PATH` into subsequent scopes and `FORGEJO_OUTPUT` into
`steps.<id>.outputs` when the step has an `id`. Shell-local state not written to
those files MUST NOT be assumed to survive.

**Run steps.** For each `run:` step the agent MUST evaluate `if` (skip when
false), interpolate fields, materialize env, write the script, start the
configured or default shell as a new process without interactive stdin, capture
stdout and stderr as one log stream, and treat exit status as the step result.

**Default shells.** WHEN step and job omit `shell`, on Windows prefer `pwsh`
when available otherwise `powershell`; on Unix prefer `bash` when available
otherwise `sh`.

**Action steps.** For each `uses:` step the agent MUST resolve and execute the
action on the host per the actions rules (composite, JavaScript, Docker when
available). Unsupported kinds MUST fail clearly.

**Job token pin.** WHEN the task includes the automatic job token, the agent
MUST expose it as `FORGEJO_TOKEN` and `GITHUB_TOKEN` in the agent-pins scope.
The agent MUST NOT treat registration credentials as `FORGEJO_TOKEN`.

**Logs and status.** WHILE a step runs, the agent MUST stream log lines to
Forgejo and local stdio, masking secret values from the task (secrets map and
job token). It MUST report step and job results over the runner protocol.

**Step stop.** WHEN a step is cancelled or times out, the agent MUST stop that
step’s process tree (process group or Job Object), not only the root PID.

**Host OS account.** The process MAY run as a dedicated OS user or as an
interactive user when host-local material requires it. That OS account is not
Forgejo runner authentication.

## Consequences

Workflows use job/step `env`, `run:`, and common `uses:` actions. Env growth is
adding a scope layer. Capacity one is one job at a time, not multi-tenant
isolation.

## Alternatives

None.

## Open Questions

None.
