# Control plane

## What

`forgejo-runner-agent` runs in two roles on the trusted host: a long-running
**service** that polls and executes jobs, and short-lived **control**
invocations of the same binary that talk to that service over a local control
channel.

## Why

Operators need a minimal command surface (status, stop, and explicit start when
not supervisor-only) without ad-hoc process hunting. One binary and one service
per install keep the target unambiguous inside the machine or VM.

## Where

Every install of the agent service and every control subcommand of
`forgejo-runner-agent`.

## Mental Model

- **Install** — one configured placement on one machine/VM (data directory,
  config, credentials, labels).
- **Service** — long-running process: control channel + declare/poll/execute
  loop (capacity one).
- **Control client** — same binary, one-shot command to the service, then exit.
- **Control channel** — local IPC for that install (Unix socket or Windows named
  pipe under install data paths). Not the Forgejo runner protocol; not a remote
  Forgejo API.
- **Singleton service** — at most one service owns an install’s control channel.

```text
supervisor → forgejo-runner-agent service
operator  → forgejo-runner-agent <command> → control channel → service
```

## Requirements

**Same binary.** Service and control client MUST be `forgejo-runner-agent`.
Control MUST NOT require a second product binary.

**Singleton per install.** At most one service per install. WHEN a second
service starts for the same install, it MUST fail to take the control channel
and exit.

**Minimal control commands.** The product MUST support at least:

- **status** — whether the service is running and basic install identity (no
  secrets)
- **stop** — orderly stop of the service over the control channel

**start** MAY be a product command or left to the supervisor only; WHEN start is
not a product command, supervisors start the service role explicitly. The
product MUST NOT grow a large remote-management surface; live controls stay
minimal.

**Control through the channel.** status and stop against the live service MUST
use the control channel and install identity—NEVER “signal a random process with
a similar name” alone.

**Channel locality.** The control channel MUST be local to the machine and
scoped to the install’s data paths. It is NOT a Forgejo network API.

**No service, clear failure.** WHEN status/stop run and no service holds the
channel, the client MUST fail not-running—NEVER invent or implicitly start a
service unless the invoked command is explicitly **start**.

**Job loop stays in the service.** Only the service claims tasks and runs steps.
Control clients MUST NEVER claim Forgejo tasks.

## Consequences

Supervisors start the service role. Operators run `forgejo-runner-agent status`
and `forgejo-runner-agent stop`. One VM or laptop session maps to one install
unless deliberately configured otherwise. Extra machines mean extra installs.

## Alternatives

None.

## Open Questions

None.
