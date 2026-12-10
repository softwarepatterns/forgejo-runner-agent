# Process model

## What

How `forgejo-runner-agent` runs as a **foreground** program: **one-job** vs
**continuous** modes, local logs on stdout/stderr, job logs to Forgejo, and
shutdown on OS signals.

## Why

The agent is started by an operator, cloud-init, or an OS unit as the main
process. Local logs and stop must work without a second local daemon or local
control RPC. Forgejo still receives step logs and job results over the runner
protocol.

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
  from a process parent: orderly exit, not a separate local stop RPC.

Upstream commands (external reference): `forgejo-runner one-job`,
`forgejo-runner daemon`; one-job supports `--wait` and `--handle`. This
product’s modes follow that split; the binary name remains
`forgejo-runner-agent`.

## Requirements

**Foreground only.** Job polling and execution MUST run in the foreground
process the operator or supervisor started. The product MUST NOT require a
background local control daemon or local IPC client to run jobs, write local
logs, or stop.

**one-job default.** WHEN the operator starts the agent without selecting
continuous mode, the process MUST use **one-job** semantics: at most one job,
then exit.

**one-job empty queue.** WHEN one-job runs without wait and no task is
assigned, the process MUST exit without claiming a job. Exit status MUST differ
from a failed job so callers can distinguish “no task” from “job failed”.

**one-job wait.** WHEN wait is enabled, one-job MUST keep polling until a task
is assigned, a wait timeout fires (if configured), or a shutdown signal is
received.

**continuous.** WHEN continuous mode is selected, the process MUST keep
polling and running jobs (capacity one) until a shutdown signal is received.

**Capacity one in both modes.** Neither mode may run two jobs at once for the
same install.

**Local logs.** Agent diagnostics and run-step output the process prints MUST
go to stdout and/or stderr of the foreground process. Secret values MUST be
masked on local logs the same way they are masked toward Forgejo when the agent
knows them from the task.

**Forgejo logs.** WHILE a job runs, the agent MUST stream step logs and report
step/job results to Forgejo over the runner protocol, independent of local
stdio.

**Shutdown signals.** ON SIGINT, SIGTERM, or the platform equivalent stop
signal, the process MUST shut down in order: stop claiming new work; if a job is
running, stop the current step process tree, report cancellation or failure to
Forgejo when the protocol still allows, then exit. Ctrl-C in an interactive
terminal MUST trigger that path (SIGINT).

**Stop via signal.** Stop is signal-based or termination of the foreground
process. The product MUST NOT define a separate local RPC stop service as the
primary stop mechanism.

**Supervisors run the binary.** OS units or container entrypoints MUST exec
`forgejo-runner-agent` in the chosen mode as the main process (oneshot for
one-job; long-running unit for continuous). Restart policies MUST NOT restart
one-job in a loop that repeatedly claims jobs without an explicit re-invoke.
Restart-on-failure fits continuous.

## Consequences

Ephemeral VMs run one-job (often with wait) and exit when done. Long-running
hosts run continuous under a unit that sends SIGTERM on stop. Operators read
stdout/stderr or the unit journal; the Actions UI shows job logs. Mode names
map to upstream `one-job` and `daemon`.

## Alternatives

None.

## Open Questions

None.
