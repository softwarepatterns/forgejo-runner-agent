# Authentication

## What

How `forgejo-runner-agent` authenticates to Forgejo: it is a **runner**, not a
Forgejo **user**. The only credential the product stores and uses for its
runner-protocol loop is the **runner registration** uuid and token. The **job
token** on each task is injected into run steps and is not runner
authentication. The OS account that runs the process is not Forgejo
authentication.

## Why

Forgejo separates runner-protocol identity from user API identity. Polling and
claiming jobs requires a registered runner. Using a user PAT or the OS login
user as runner authentication misconfigures the agent and risks placing the
wrong secret in the wrong store.

## Where

Binding and clearing the registration credential, every runner-protocol call,
and construction of run-step environment (job token only). Creating the runner
in Forgejo (UI or API by a human or separate tool) is outside the agent’s
runtime auth—only the resulting uuid/token is bound into the install.

## Mental Model

- **Runner identity** — Forgejo’s runner record after registration (scope: repo,
  user, org, or instance). Authenticated only by registration **uuid** +
  **token** on the runner protocol (`x-runner-uuid`, `x-runner-token`).
- **Registration credential** — that uuid and token, stored per install for
  server S. This is the application’s Forgejo auth material.
- **User identity** — a Forgejo account with a PAT or password. Used by people
  or separate tools (for example the `forgejo` CLI) to register or administer
  runners via UI or REST. **Not** how `forgejo-runner-agent` authenticates
  poll, claim, or report.
- **Job token** — automatic token on the **task** (`forgejo.token` /
  `FORGEJO_TOKEN`); minted when the job is assigned; injected into step env;
  job-scoped; not the registration credential and not a user session.
- **OS account** — the system user the process runs as. Affects host files,
  Keychain, and signing material. Not Forgejo runner or user authentication.
- **Server** — Forgejo base URL for one instance.
- **Store** — `file` (install data directory) or `keychain` (OS credential
  store) for the **registration credential** only.

```text
(human/UI/API) register runner → uuid + token
bind into install store
  → process uses uuid/token on runner protocol only

FetchTask task
  → job token from task → step env FORGEJO_TOKEN only
```

## Requirements

**Runner protocol auth.** WHEN the process speaks the runner protocol to server
S, it MUST authenticate only with the stored registration credential for S. It
MUST NEVER use a Forgejo user PAT, password, or OS credentials as
runner-protocol auth. The product MUST NOT require a Forgejo user login to run
one-job or continuous polling. Creating the runner in Forgejo (UI or API under a
user allowed to register runners) is out-of-band; the agent binds the issued
uuid and token and uses only that for the job loop.

**OS account is not Forgejo auth.** WHICH OS user runs the process MUST NOT
select, replace, or imply Forgejo runner identity. Runner identity comes only
from the bound registration credential for server S.

**Registration before protocol use.** WHEN no registration credential is stored
for S, start SHALL fail as not authenticated. The process MUST NEVER invent a
uuid/token pair.

**Job token from task only.** WHEN constructing run step environment, the agent
MUST set `FORGEJO_TOKEN` from the assigned task’s automatic job token (when
present). It MUST NEVER use the registration token as `FORGEJO_TOKEN`, and MUST
NEVER require configuring `FORGEJO_TOKEN` at install for normal job API access.

**No environment secret or server intake.** The product MUST NEVER read
registration tokens or job tokens from process environment variables for intake
or as the stored registration credential. Intake of the registration credential
MUST be flags and/or TTY no-echo only. The product MUST NEVER select server S
from a product-defined environment variable; S comes only from install
configuration or explicit command flags.

**Stores.** Support `file` and `keychain` for the registration credential on
Linux, Windows, and macOS (keychain backend differs by OS). Default `--store`
SHALL be `file`. WHEN `--store keychain` is requested and unavailable, fail—
NEVER silent fallback to `file`.

**One registration credential per server per install.** WHEN saved for S,
exactly one active registration credential SHALL remain for S. Failed save MUST
leave the prior credential intact. Stored material MUST include `uuid` and
`token` (not a bare token without uuid).

**Clear and status.** Clear for S removes the stored registration credential for
S. Status reports server, store kind, and whether a registration credential is
present—without printing the token or other secrets. Only an explicit reveal
command may write the registration token to stdout.

## Consequences

Install binds runner uuid/token once. Forgejo authenticates the agent as a
**runner**, not a signed-in user. The OS user is chosen for host needs (signing,
file permissions). Each job may receive `FORGEJO_TOKEN` for step-level repo API
access. Workflow secrets remain the path for additional PATs inside jobs—not the
agent’s stored registration credential.

## Alternatives

None.

## Open Questions

None.
