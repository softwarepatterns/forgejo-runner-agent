# Install

## What

How `forgejo-runner-agent` is placed on a **trusted machine or VM**: versioned
binary, minimal install configuration, registration bind, and an OS supervisor
for the service role.

## Why

Operators bring machines they trust. The agent must install as a clear binary
inside that boundary, stay running as appropriate for the situation, and never
ship registration secrets in the release.

## Where

Linux (including fly.io-style VMs/instances), Windows laptops or VMs, and macOS
laptops or VMs where this product’s packages or images are used.

## Mental Model

- **Release artifact** — versioned `forgejo-runner-agent` binary (and package
  wrappers: container image, Homebrew, MSI/Scoop) without registration secrets.
- **Install** — one placement on one machine/VM (data directory, config, labels,
  credentials): the trust unit and singleton service unit.
- **Install configuration** — minimal local settings: Forgejo server base URL,
  label list, data paths; registration credential via auth bind. Server and
  runner lifecycle beyond that use the **Forgejo API** (or UI), not a second
  product control plane on the server.
- **Supervisor** — OS or container mechanism that starts the **service** role
  and restarts it on failure (container init, LaunchAgent, Scheduled Task).

## Requirements

**Binary install unit.** Operators install versioned `forgejo-runner-agent` for
that OS and architecture. Packaging MAY wrap it but MUST resolve to running that
binary.

**Trusted machine or VM.** Install docs and packaging MUST treat the target as a
trusted host. The product MUST NOT describe itself as providing multi-tenant job
isolation on a shared host.

**Minimal local config.** Local configuration MUST stay minimal (server URL,
labels, paths, store choice). Runner registration, listing, and job inspection
against Forgejo MUST use Forgejo’s HTTP APIs (or human UI), not a proprietary
server-side agent API.

**Install-time binding.** Server URL, labels, and registration credential MUST
be supplied at install or explicit bind—NEVER baked into the published release
as the live uuid/token.

**Supervisor by situation.**

- Linux container/VM agent installs MUST run the service under a PID 1 that
  reaps children and forwards stop signals.
- macOS laptop installs MUST use a LaunchAgent with keep-alive in the logged-in
  user session.
- Windows laptop installs MUST use a logon Scheduled Task (or equivalent user
  session start) in the logged-in user session.

**macOS job PATH.** WHEN started by launchd, the service MUST establish a usable
default PATH for run steps (or install `env` that does), so steps do not depend
on an interactive shell profile.

## Consequences

Each VM or laptop is one trust domain and typically one install. fly.io-style
hosts get image + init. Laptops get user-session supervisors for Keychain/certs.
More isolation means more VMs, each with its own agent install.

## Alternatives

None.

## Open Questions

None.
