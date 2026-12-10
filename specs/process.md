# Process model

## What

How `forgejo-runner-agent` runs as a **foreground** program: **one-job** vs
**continuous** modes, local logs on stdout/stderr, job logs to Forgejo, and
shutdown on OS signals.

## Why

The agent is started by an operator, cloud-init, or an OS unit as the main
process. Local logs and stop must work on that process alone. Forgejo still
receives step logs and job results over the runner protocol.

## Where

Every invocation of the `forgejo-runner-agent` binary that polls or executes
jobs.

## Mental Model

- **Foreground process** — the agent is the main process of the invocation; the
  process exits when that invocation’s work ends (one-job) or on shutdown
  (continuous).
- **one-job mode** — declare, poll, run at most one job (capacity one), report,
  then **exit**. Default mode. Corresponds to upstream `forgejo-runner one-job`.
- **continuous mode** — declare and poll in a loop until shutdown; still
  capacity one job at a time. Corresponds to upstream `forgejo-runner daemon`.
- **wait** — in one-job mode, optionally block until a task is assigned instead
  of exiting when no task is available (upstream `one-job --wait` / `-w`).
- **Local log** — process stdout and stderr for the operator and process parent.
- **Forgejo job log** — step log lines and job/step status via the runner
  protocol (`UpdateLog` / `UpdateTask`).
- **Signal shutdown** — SIGINT (Ctrl-C), SIGTERM, and equivalent Windows stop
  from a process parent: orderly exit of this process.
- **Process parent** — cloud-init, container entrypoint, interactive shell, or
  OS unit that execs the agent as the main process.

Upstream `forgejo-runner` commands `one-job` and `daemon` (with `one-job --wait`
/ `--handle`) correspond to these modes; this product’s binary remains
`forgejo-runner-agent`.

## Requirements

**Single foreground process.** Job polling, execution, local logs, and stop MUST
run in the one process the operator or process parent started. The product MUST
NOT require another local process, daemon, or RPC to run jobs, write logs, or
stop.

**one-job default.** WHEN the operator starts the agent without selecting
continuous mode, the process MUST use **one-job**: at most one job, then exit.

**one-job empty queue.** WHEN one-job runs without wait and no task is
assigned, the process MUST exit without claiming a job. Exit status MUST differ
from a failed job so callers can distinguish “no task” from “job failed”.

**one-job wait.** WHEN wait is enabled, one-job MUST keep polling until a task
is assigned, a wait timeout fires (if configured), or a shutdown signal is
received.

**continuous.** WHEN continuous mode is selected, the process MUST keep
polling and running jobs until a shutdown signal is received.

**Capacity one in both modes.** Neither mode may run two jobs at once for the
same install.

**Local logs.** Agent diagnostics and run-step output MUST go to stdout and/or
stderr. Secret values known from the task MUST be masked on local logs the same
way they are masked in logs sent to Forgejo.

**Forgejo logs.** WHILE a job runs, the agent MUST stream step logs and report
step/job results to Forgejo over the runner protocol, independent of local
stdio.

**Shutdown signals.** ON SIGINT, SIGTERM, or the platform equivalent stop
signal, the process MUST: stop claiming new work; if a job is running, stop the
current step process tree, report cancellation or failure to Forgejo when the
protocol still allows; then exit. Interactive Ctrl-C MUST use SIGINT on that
path. Stop MUST NOT depend on a separate local stop command or RPC.

**Process parents.** OS units or container entrypoints MUST exec
`forgejo-runner-agent` in the chosen mode as the main process (oneshot for
one-job; long-running unit for continuous). Restart policies MUST NOT restart
one-job in a loop that repeatedly claims jobs without an explicit re-invoke.
continuous MAY use restart-on-failure.

## Consequences

Ephemeral VMs run one-job (often with wait) and exit when done. Long-running
hosts run continuous under a unit that sends SIGTERM on stop. Operators read
stdout/stderr or the unit journal; the Actions UI shows job logs. Mode names
map to upstream `one-job` and `daemon`.

## Alternatives

None.

## Open Questions

None.
