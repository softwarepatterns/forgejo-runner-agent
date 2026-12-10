# Install

## What

How `forgejo-runner-agent` is placed on a **trusted machine or VM**: versioned
binary, minimal install configuration, registration bind, and how the OS or
cloud starts the **foreground** process (one-job or continuous).

## Why

Operators install on machines they trust. The agent must be a versioned binary
on that host, started as a normal main process, without registration secrets in
the release.

## Where

Linux (including fly.io-style VMs and instances), Windows laptops or VMs, and
macOS laptops or VMs where this product’s packages or images are used.

## Mental Model

- **Release artifact** — versioned `forgejo-runner-agent` binary (and package
  wrappers: container image, Homebrew, MSI/Scoop) without registration secrets.
- **Install** — one placement on one machine or VM (data directory, config,
  labels, credentials).
- **Install configuration** — minimal local settings: Forgejo server base URL,
  label list, data paths; registration credential via auth bind. Runner
  registration and inspection on the server use the **Forgejo API** or UI.
- **Process parent** — cloud-init, container entrypoint, interactive shell, or
  OS unit that **execs** the agent in one-job or continuous mode as the main
  process (not a local control RPC).

## Requirements

**Binary install unit.** Operators install versioned `forgejo-runner-agent` for
that OS and architecture. Packaging MAY wrap it but MUST resolve to running that
binary.

**Trusted machine or VM.** Install documentation and packaging MUST treat the
target as a trusted host. The product MUST NOT claim multi-tenant job isolation
on a shared host.

**Minimal local config.** Local configuration MUST stay minimal (server URL,
labels, paths, store choice, mode-related flags such as wait). Runner
registration, listing, and job inspection against Forgejo MUST use Forgejo’s
HTTP APIs or UI.

**Install-time binding.** Server URL, labels, and registration credential MUST
be supplied at install or explicit bind—NEVER baked into the published release
as the live uuid/token.

**Start the binary.** Parents MUST start `forgejo-runner-agent` in the chosen
mode as the foreground main process. one-job MUST exit when done (oneshot).
continuous MUST run under a long-running unit that stops the process with
SIGTERM or the platform equivalent.

**Supervisor pairing.**

- one-job: oneshot or run-once entrypoints; MUST NOT restart in a loop that
  repeatedly claims jobs without an explicit re-invoke.
- continuous: long-running unit or LaunchAgent/Scheduled Task MAY restart on
  failure; stop MUST deliver a termination signal to the agent process.
- Linux containers: PID 1 MUST reap children and forward stop signals to the
  agent when the agent is the supervised workload.
- macOS/Windows laptop continuous: user-session start so signing material in
  that session remains reachable.

**macOS job PATH.** WHEN started by launchd, the process MUST establish a usable
default PATH for run steps (or install `env` that does).

## Consequences

Ephemeral VMs: boot, one-job (often with wait), exit, teardown. Long-running
hosts: continuous under a unit; stop sends SIGTERM. Each VM or laptop is one
trust domain. Separate trust domains require separate VMs or installs.

## Alternatives

None.

## Open Questions

None.
