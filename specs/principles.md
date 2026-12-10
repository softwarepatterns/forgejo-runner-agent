# Principles

## What

Product-wide rules for `forgejo-runner-agent`: how work is matched to machines,
where the agent runs, how jobs execute, and what form the shipped program takes.

## Why

Jobs that need a particular OS, architecture, or host-local material cannot run
on a generic multi-tenant worker. Matching must be explicit. The agent must live
**inside** a trusted machine or VM as an internal actor. The installable unit is
one binary operators place on machines they control.

## Where

Every install of `forgejo-runner-agent` (Linux instance or VM, Windows laptop or
VM, macOS laptop or VM) and every release of that binary.

## Mental Model

- **`forgejo-runner-agent`** — this product’s binary (not upstream
  `forgejo-runner`). Service and control client are the same executable.
- **Agent** — the process running **inside** a trusted machine or VM: it is an
  internal actor on that OS, not a hypervisor and not an isolator of untrusted
  jobs.
- **Trusted host** — the machine or VM where the agent is installed; that
  boundary is the trust and blast-radius boundary for every job the agent runs.
- **Capability** — a property a job may require (for example `windows`, `amd64`,
  `signing`).
- **Label** — the Forgejo Actions name the agent declares for a capability and a
  job lists under `runs-on`.
- **Job** — one Forgejo Actions unit of work; steps run in order on the agent’s
  machine.
- **Run step** — a step with `run:` executed by a **shell** (interpreter
  process). This product executes run steps only.
- **Shell** — the interpreter that runs a `run:` script (bash, sh, pwsh,
  powershell, cmd, …).
- **Action step** — a step with `uses:` (remote/local/docker action). Not
  executed by this product.
- **Waiting job** — assignable job with no runner yet; waits until a matching
  online agent claims it.
- **Runner protocol** — Forgejo Connect HTTP API for declare/fetch/report;
  distinct from Forgejo REST (`/api/v1`) for register/inspect.
- **Registration credential** — runner `uuid` and `token` from Forgejo
  registration; authenticates the runner protocol.
- **Job token (`FORGEJO_TOKEN`)** — automatic token Forgejo places on the
  **task** when the job is assigned; the agent injects it into step env. Not an
  install-time secret.

## Requirements

**Capabilities are labels.** The agent advertises capabilities only as Forgejo
runner labels. A job demands capabilities only via `runs-on`. The agent accepts
a job only when it holds every label in that job’s `runs-on` list.

**Waiting is the match mechanism.** WHEN no online agent holds every required
label, the job MUST remain waiting. The agent MUST NOT clear that wait by
widening labels or claiming unmatched jobs.

**Trusted host, no job isolation.** The agent MUST run as a process on the
installed machine or VM OS. It NEVER provides a sandbox, container backend, or
LXC backend for jobs. Callers who need isolation between jobs MUST use separate
machines or VMs (separate installs), not features of this agent.

**Agent inside the boundary.** `forgejo-runner-agent` is named and designed as
an in-machine agent. It MUST NOT be confused with upstream `forgejo-runner` on
PATH, in packages, or in docs.

**Run steps only.** The agent MUST execute `run:` steps. It MUST NOT execute
`uses:` action steps.

**Capacity one.** The service MUST run at most one job at a time per install.

**Whole job.** Claiming a task takes the entire job. The agent MUST run that
job’s run steps and report outcomes; it MUST NOT claim a job it will not
execute.

**One program shape.** One Rust program built per target OS and architecture
(`cfg` for OS-specific behavior). Situations differ by labels, configuration,
and packaging—NEVER by a second executor for the same protocol and host
semantics.

**JSON runner protocol.** HTTP JSON bodies for the runner protocol. Build and
runtime MUST NOT require generating or compiling protobuf stubs to run.

**Credentials stay off the release.** Release artifacts MUST NOT embed live
registration uuid/token pairs or an estate-only forced instance binding.
Install binds server URL and registration credential separately from the
versioned binary.

**Separate shell per run step.** Each `run:` step MUST start a new shell
process. The agent MUST NOT keep one long-lived shell for the whole job as the
step model.

## Consequences

Laptops and intermittent VMs are valid: jobs wait until those agents are
online. Signing and other host-local material work because the agent shares the
machine’s user/OS environment. Concurrent untrusted tenants are not a supported
deployment; split VMs instead. The binary name avoids collision with upstream
`forgejo-runner`.

## Alternatives

None.

## Open Questions

None.
