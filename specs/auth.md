# Authentication

## What

How `forgejo-runner-agent` obtains, stores, and uses Forgejo credentials: the
**registration credential** for the runner protocol, optional **operator**
credentials for Forgejo REST, and the **job token** injected from each task.

## Why

Operators attach a trusted machine without baking secrets into releases or
leaving long-lived tokens in the process environment. Job steps need
`FORGEJO_TOKEN` from Forgejo’s task assignment, not from install config. The
same rules hold on Linux, Windows, and macOS.

## Where

Bind/register setup, clear, status, runner-protocol calls, optional REST
register/inspect calls, and step environment construction for each job.

## Mental Model

- **Server** — Forgejo base URL for one instance.
- **Registration credential** — runner `uuid` and `token` issued at runner
  registration; used only as `x-runner-uuid` / `x-runner-token` on the runner
  protocol.
- **Operator credential** — optional user PAT for REST (`Authorization: token
  <access_token>`, scheme word `token`, never `Bearer`) when this binary
  registers or inspects via `/api/v1`.
- **Job token** — automatic token on the **task** (`forgejo.token` /
  `FORGEJO_TOKEN`); minted by Forgejo when the job is assigned; injected into
  run step env by the agent; not stored as the install registration secret.
- **Store** — `file` (install data directory) or `keychain` (OS credential
  store).
- **Active registration credential** — the one registration uuid/token bound to
  server S for this install.

```text
bind registration for server S
  → intake (flags and/or TTY no-echo only)
  → store uuid+token (file | keychain)
  → service → runner protocol headers

FetchTask task
  → job token from task → step env FORGEJO_TOKEN
```

## Requirements

**Registration before protocol use.** WHEN the service speaks the runner
protocol to server S, it MUST load a registration credential already stored for
S. It MUST NEVER invent a uuid/token pair. WHEN none is stored for S, service
start SHALL fail as not authenticated.

**Job token from task only.** WHEN constructing run step environment, the agent
MUST set `FORGEJO_TOKEN` from the assigned task’s automatic job token (when
present). It MUST NEVER use the registration token or operator PAT as
`FORGEJO_TOKEN`. It MUST NEVER require the operator to configure `FORGEJO_TOKEN`
at install for normal job API access.

**No environment secret intake.** The product MUST NEVER read registration
tokens, operator PATs, passwords, or job tokens from process environment
variables for intake or as the stored registration credential. Intake MUST be
flags and/or TTY no-echo only.

**No environment server selection.** The product MUST NEVER select the Forgejo
server from a product-defined environment variable. Server S is established only
by install configuration or explicit command flags.

**Stores.** Support `file` and `keychain`. Default `--store` SHALL be `file`.
WHEN `--store keychain` is requested and unavailable, fail—NEVER silent fallback
to `file`.

**One registration credential per server per install.** WHEN saved for S,
exactly one active registration credential SHALL remain for S. Failed save MUST
leave the prior credential intact.

**Registration credential shape.** Stored material MUST include `uuid` and
`token`. MUST NOT be a bare token without uuid. Status and logs MUST NEVER print
the token; only an explicit reveal command may write it to stdout.

**Operator PAT (optional).** WHEN the binary calls Forgejo REST to register or
inspect, it MUST send `Authorization: token <access_token>`. That credential is
separate from registration and from job token. Password minting, if offered,
stores the issued access token only—never the password.

**Forgejo API for registration lifecycle.** Creating or viewing runners on the
server uses Forgejo’s API or UI; the agent persists the resulting registration
credential locally after bind/register.

**Clear and status.** Clear/logout for S removes stored secrets for S. Status
reports server, store kind, and whether a registration credential is present—
without printing secrets.

**Cross-OS parity.** File and keychain semantics hold on Linux, Windows, and
macOS; only the keychain backend differs.

## Consequences

Install binds registration uuid/token once. Each job gets a fresh automatic job
token from Forgejo inside the task. Steps can call the repo API with
`FORGEJO_TOKEN` without the operator placing that token in install config.
Registration uuid/token never appears as the step job token.

## Alternatives

None.

## Open Questions

None.
