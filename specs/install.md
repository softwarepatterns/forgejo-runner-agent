# Install

## What

How `forgejo-runner-agent` is placed on a **trusted machine or VM**: versioned
binary, minimal install configuration, registration bind, host tool
expectations, and how the process parent starts the foreground agent.

## Why

Operators install on machines they trust. The agent must be a versioned binary
on that host, started as a normal main process, without registration secrets in
the release. Actions and shells depend on ordinary host tools.

## Where

Linux (including fly.io-style VMs and instances), Windows laptops or VMs, and
macOS laptops or VMs where this product’s packages or images are used.

## Mental Model

- **Release artifact** — versioned `forgejo-runner-agent` binary (and package
  wrappers) without registration secrets.
- **Install** — one placement on one machine or VM (data directory, config,
  labels, credentials, action cache under data_dir).
- **Install configuration** — minimal local settings: server URL, data_dir,
  labels, optional store, optional `default_actions_url`, optional version,
  mode-related flags. Runner registration and inspection on the server use the
  Forgejo API or UI.
- **Process parent** — cloud-init, container entrypoint, interactive shell, or
  OS unit that execs the agent as the main process.
- **Host tools** — programs on PATH the agent invokes: shell interpreters, and
  when actions need them **git**, **node**, **docker**.

## Requirements

**Binary install unit.** Operators install versioned `forgejo-runner-agent` for
that OS and architecture. Packaging MAY wrap it but MUST resolve to running that
binary.

**Trusted machine or VM.** Install documentation and packaging MUST treat the
target as a trusted host. The product MUST NOT claim multi-tenant job isolation
on a shared host.

**Minimal local config.** Local configuration MUST stay minimal (server URL,
labels, paths, store, default_actions_url, wait-related options). Runner
registration, listing, and job inspection against Forgejo MUST use Forgejo’s
HTTP APIs or UI.

**Install-time binding.** Server URL, labels, and registration credential MUST
be supplied at install or explicit bind—NEVER baked into the published release
as the live uuid/token.

**Start the binary.** Process parents MUST exec `forgejo-runner-agent` in the
chosen mode as the foreground main process.

- one-job: oneshot or run-once; MUST exit when done; MUST NOT restart in a loop
  that repeatedly claims jobs without an explicit re-invoke.
- continuous: long-running unit or LaunchAgent/Scheduled Task; stop MUST deliver
  SIGTERM or platform equivalent; MAY restart on failure.
- Linux containers: when the agent is the supervised workload, PID 1 MUST reap
  children and forward stop signals to the agent.
- macOS/Windows laptop continuous: user-session start so signing material in
  that session remains reachable.

**macOS job PATH.** WHEN started by launchd, the process MUST establish a usable
default PATH for steps (or install `env` / config that does).

**Host tools.** Documentation MUST state that remote actions need **git**,
JavaScript actions need **node**, and Docker actions need a working **Docker
context**. The agent does not bundle those tools or start dockerd.

**Action cache path.** Action checkouts MUST live under the install `data_dir`
(not only ephemeral temp). Temp directories MAY be used for download scratch.

## Consequences

Ephemeral VMs: boot, one-job (often with wait), exit, teardown. Long-running
hosts: continuous under a unit. Images that run common `uses:` actions preinstall
git/node and optionally expose Docker. Each VM or laptop is one trust domain.

## Alternatives

None.

## Open Questions

None.
