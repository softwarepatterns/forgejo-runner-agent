# forgejo-runner-agent

**`forgejo-runner-agent`** is a Forgejo Actions runner process installed on a
trusted machine or VM. It advertises **capabilities** as runner **labels**,
claims matching jobs, and executes **run steps** on that machine’s OS.

## Purpose

Jobs that require a specific operating system, architecture, or host-local
material (for example OS code signing) declare required labels. They wait until
a machine that advertises every required label is online with this agent
running. Operators install the agent on machines they trust (VM, fly.io
instance, Windows or macOS laptop). The product does not isolate untrusted jobs
on a shared multi-tenant host.

## Design

One Rust binary, **`forgejo-runner-agent`**, is built per target OS and
architecture. It runs in the **foreground** on that machine or VM: no job
container or LXC backend, no local control daemon.

**Modes** (corresponding to upstream `forgejo-runner one-job` / `daemon`):

- **one-job** (default) — at most one job, then exit (optional wait for a job).
- **continuous** — poll until SIGINT/SIGTERM (or platform equivalent).

Both modes use **capacity one**. The agent uses Forgejo’s runner protocol over
HTTP JSON (Connect), runs each `run:` step in its own **shell**, writes local
logs to **stdout/stderr**, and streams job logs to Forgejo. Stop is **Ctrl-C /
SIGTERM**. Authentication to Forgejo is as a **runner** (registration uuid/token
bound at install), not a Forgejo user login. Job `FORGEJO_TOKEN` comes from the
assigned task for steps only.

## Requirements

- Install on a **trusted machine or VM**. For separate trust domains, use
  separate VMs or installs.
- Jobs execute on the machine OS (**run steps** only; no `uses:` action steps).
- Labels are the capability contract (`runs-on` ↔ runner labels).
- A waiting job stays waiting until a matching online agent claims it.
- At most **one** job runs at a time per install.
- Step state uses the job workspace and `FORGEJO_ENV` / `FORGEJO_OUTPUT` /
  `FORGEJO_PATH`.
- Desired behavior lives under `specs/`.

## Examples

A job with `runs-on: [windows, amd64, signing]` waits until a Windows amd64 VM
or laptop running `forgejo-runner-agent` with those labels is online. An
ephemeral VM can run one-job with wait, execute the job, exit, then be
destroyed. A long-running host can run continuous until the supervisor sends
SIGTERM.
