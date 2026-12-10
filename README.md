# forgejo-runner-agent

**`forgejo-runner-agent`** is a Forgejo Actions runner process installed on a
trusted machine or VM. It advertises **capabilities** as runner **labels**,
claims matching jobs, and runs **steps** on that machine’s OS (`run:` shells and
host-executed `uses:` actions).

## Purpose

Jobs that require a specific operating system, architecture, or host-local
material (for example OS code signing) declare required labels. They wait until
a machine that advertises every required label is online with this agent
running. Operators install the agent on machines they trust (VM, fly.io
instance, Windows or macOS laptop). The product does not isolate untrusted jobs
on a shared multi-tenant host.

## Design

One Rust binary, **`forgejo-runner-agent`**, is built per target OS and
architecture. It runs in the **foreground** on that machine or VM: no LXC job
backend.

**Modes** (corresponding to upstream `forgejo-runner one-job` / `daemon`):

- **one-job** (default) — at most one job, then exit (optional wait for a job).
- **continuous** — poll until SIGINT/SIGTERM (or platform equivalent).

Both modes use **capacity one**. The agent uses Forgejo’s runner protocol over
HTTP JSON (Connect). Steps use **env scopes**, a small **expression** grammar
over a **context tree** with a **function registry**, and **actions** fetched
into `data_dir` (composite / node / docker when Docker is available). Local logs
go to **stdout/stderr**; job logs go to Forgejo. Stop is **Ctrl-C / SIGTERM**.
Authentication is as a **runner** (registration uuid/token), not a Forgejo user
login. Job `FORGEJO_TOKEN` comes from the assigned task.

## Requirements

- Install on a **trusted machine or VM**. Separate trust domains → separate
  VMs/installs.
- Labels are the capability contract (`runs-on` ↔ runner labels).
- A waiting job stays waiting until a matching online agent claims it.
- At most **one** job runs at a time per install.
- Host tools as needed: shells always; **git** / **node** / **docker** for
  actions.
- Desired behavior lives under `specs/`.

## Examples

A job with `runs-on: [windows, amd64, signing]` waits until a Windows amd64 host
running `forgejo-runner-agent` with those labels is online. An ephemeral VM can
run one-job with wait, execute the job, exit, then be destroyed. A long-running
host can run continuous until the supervisor sends SIGTERM.
