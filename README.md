# Forgejo Runner Agent

This repository is the product home for **`forgejo-runner-agent`**: a Forgejo
Actions runner that runs **as an agent inside a trusted machine or VM**,
advertises **capabilities** as runner **labels**, claims matching jobs, and
executes **run steps** on that machine’s OS.

## Purpose

Some jobs need a specific operating system, architecture, or host-local material
(for example OS code signing). Those jobs declare required labels and wait until
a machine that advertises every required label is online with this agent
running. Operators install the agent on machines they trust (a VM, a fly.io
instance, a Windows or macOS laptop)—not as multi-tenant isolated CI.

## Design

One Rust binary, **`forgejo-runner-agent`**, is built per target OS and
architecture. It runs **inside** the trust boundary of that machine or VM as an
internal actor: no job sandbox, no container/LXC backend. Situations differ by
labels, config, and packaging. The agent speaks Forgejo’s runner protocol over
HTTP JSON (Connect), polls with **capacity one**, claims a whole job, runs each
`run:` step in its own **shell**, streams logs, and reports results. The same
binary is the long-running **service** and short-lived **control** client.
Registration credentials are bound at install time and never shipped in
releases. Job `FORGEJO_TOKEN` comes from the assigned task, not from install
config.

## Requirements

- Install on a **trusted machine or VM**; isolation between untrusted jobs is
  out of scope—use separate VMs/installs if you need separate trust domains.
- Jobs execute on the machine OS (**run steps** only; no `uses:` action steps).
- Labels are the capability contract (`runs-on` ↔ runner labels).
- A waiting job stays waiting until a matching online agent claims it.
- At most **one** job runs at a time per install.
- Step state uses the job workspace and `FORGEJO_ENV` / `FORGEJO_OUTPUT` /
  `FORGEJO_PATH`.
- Desired behavior lives under `specs/`.

## Examples

A job with `runs-on: [windows, amd64, signing]` waits until a Windows amd64 VM
or laptop running `forgejo-runner-agent` with those labels is online; that agent
claims the job and runs its `run:` steps on that OS.
