# Principles

## What

Product-wide rules for `forgejo-runner-agent`: how work is matched to machines,
where the agent runs, how jobs execute, and what form the shipped program takes.

## Why

Jobs that need a particular OS, architecture, or host-local material cannot run
on a generic multi-tenant worker. Matching must be explicit. The agent runs as a
process on a trusted machine or VM. The installable unit is one foreground
binary operators place on machines they control.

## Where

Every install of `forgejo-runner-agent` (Linux instance or VM, Windows laptop or
VM, macOS laptop or VM) and every release of that binary.

## Mental Model

- **`forgejo-runner-agent`** — this product’s binary. Not upstream
  `forgejo-runner`. One foreground program with modes **one-job** (default: at
  most one job then exit) and **continuous** (poll until shutdown signal).
- **Agent** — the process on a trusted machine or VM that declares labels,
  claims jobs, and runs steps on that OS. It does not provide an LXC or
  disposable-job-container backend; host tools (git, node, docker) run steps and
  actions.
- **Trusted host** — the machine or VM where the agent is installed. That host
  is the security boundary for every job the agent runs.
- **Install** — one placement of the agent on one host (data directory, config,
  labels, registration credential).
- **Capability** — a property a job may require (for example `windows`, `amd64`,
  `signing`).
- **Label** — the Forgejo Actions name the agent declares for a capability and a
  job lists under `runs-on`.
- **Job** — one Forgejo Actions unit of work; steps run in order on the agent’s
  machine.
- **Run step** — a step with `run:` executed by a **shell**.
- **Action step** — a step with `uses:`; resolved and executed on the host
  (composite, JavaScript, or Docker when a Docker context is available).
- **Shell** — the interpreter that runs a `run:` script (bash, sh, pwsh,
  powershell, cmd, and other configured interpreters).
- **Waiting job** — assignable job with no runner yet; waits until a matching
  online agent claims it.
- **Runner protocol** — Forgejo Connect HTTP API for declare, fetch, and report;
  distinct from Forgejo REST (`/api/v1`) for register and inspect.
- **Registration credential** — runner `uuid` and `token` from Forgejo
  registration; the agent’s only Forgejo auth for the runner protocol (not a
  user PAT or OS login).
- **Task** — runner-protocol payload for one job attempt (workflow for this job,
  context, secrets, variables, needs outputs, job token).
- **Job token (`FORGEJO_TOKEN`)** — automatic token on the task when the job is
  assigned; injected into step env; not runner login and not install-time
  material.
- **Actions secrets / variables** — maps on the task from Forgejo (`secrets`,
  `vars`); secret values are masked in logs.
- **Context tree** — nested map/list/scalar structure supplied to the expression
  evaluator (`env`, `secrets`, `vars`, `steps`, `needs`, `matrix`, `inputs`,
  `forgejo`/`github`, `runner`, …).
- **Env scopes** — ordered layers of environment maps flattened once per step
  (process baseline, job env, step env, file env, path prepends, agent pins).

## Requirements

**Capabilities are labels.** The agent advertises capabilities only as Forgejo
runner labels. A job demands capabilities only via `runs-on`. The agent accepts
a job only when it holds every label in that job’s `runs-on` list.

**Waiting is the match mechanism.** WHEN no online agent holds every required
label, the job MUST remain waiting. The agent MUST NOT accept unmatched jobs or
change labels to force a match.

**Trusted host, no job LXC backend.** The agent MUST run as a process on the
installed machine or VM OS. It NEVER provides an LXC job backend or a
Forgejo-runner-style disposable job container plane. Isolation between jobs
requires separate hosts or installs. Host tools (shell, git, node, docker) MAY
run as part of steps and actions on that OS.

**Binary identity.** The product binary MUST be `forgejo-runner-agent` and MUST
NOT be named or packaged as upstream `forgejo-runner`.

**Foreground process.** The agent MUST run as a foreground program (one-job or
continuous). Stop MUST be an OS signal (for example SIGINT / SIGTERM). Local
logs MUST be stdout/stderr; job logs MUST also go to Forgejo over the runner
protocol. The product MUST NOT require a second local process or local RPC to
run jobs, log, or stop.

**Steps on the host.** The agent MUST execute `run:` steps in shells and MUST
execute supported `uses:` action steps on the host (composite, JavaScript, and
Docker when a Docker context is available). Unsupported action kinds MUST fail
the step or job clearly.

**Capacity one.** The process MUST run at most one job at a time per install.

**Whole job.** Claiming a task takes the entire job. The agent MUST run that
job’s steps and report outcomes; it MUST NOT claim a job it will not execute.

**One program shape.** One Rust program built per target OS and architecture
(`cfg` for OS-specific behavior). Situations differ by labels, configuration,
packaging, and run mode—NEVER by a second executor for the same protocol and
host execution model.

**Simple extension points.** Expressions MUST be a small grammar over a context
tree with a **function registry**. Environment MUST be an **ordered scope
stack** materialized per step. Action kinds MUST plug in as host runners
(composite, node, docker)—not a separate product runtime.

**JSON runner protocol.** HTTP JSON bodies for the runner protocol. Build and
runtime MUST NOT require generating or compiling protobuf stubs to run.

**Credentials stay off the release.** Release artifacts MUST NOT embed live
registration uuid/token pairs or a fixed production server URL and credential
set. Install binds server URL and registration credential separately from the
versioned binary.

**Separate shell per run step.** Each `run:` step MUST start a new shell
process. The agent MUST NOT keep one long-lived shell for the whole job as the
step model.

## Consequences

Laptops and intermittent VMs are valid: jobs wait until those agents are
online. one-job fits ephemeral VMs; continuous fits long-running hosts. Signing
and host-local material work because the agent shares the machine’s user and OS
environment. Workflows may use normal `run:` and common `uses:` actions when
git/node/docker are on the host. Concurrent untrusted jobs on one host are not
supported; use separate VMs. The binary name avoids collision with upstream
`forgejo-runner`.

## Alternatives

None.

## Open Questions

None.
