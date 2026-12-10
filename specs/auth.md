# Authentication

## What

How `forgejo-runner-agent` authenticates to Forgejo: it is a **runner**, not a
Forgejo **user**. The only credential the product stores and uses for its
runner-protocol loop is the **runner registration** uuid and token. The **job
token** on each task is injected into step env and is not runner
authentication. The OS account that runs the process is not Forgejo
authentication.

## Why

Forgejo separates runner-protocol identity from user API identity. Polling and
claiming jobs requires a registered runner. Using a user PAT or the OS login
user as runner authentication misconfigures the agent. Operators need safe
intake of the registration token (flags or TTY), never process environment.

## Where

Binding and clearing the registration credential, every runner-protocol call,
and job-token pins for steps. Creating the runner in Forgejo (UI or API by a
human or separate tool) is outside the agent’s runtime auth—only the resulting
uuid/token is bound into the install.

## Mental Model

- **Runner identity** — Forgejo’s runner record after registration (scope: repo,
  user, org, or instance). Authenticated only by registration **uuid** +
  **token** on the runner protocol (`x-runner-uuid`, `x-runner-token`).
- **Registration credential** — that uuid and token, stored per install for
  server S. This is the application’s Forgejo auth material.
- **User identity** — a Forgejo account with a PAT or password. Used out-of-band
  to register or administer runners. **Not** how the agent authenticates poll,
  claim, or report.
- **Job token** — automatic token on the **task**; injected into step env;
  job-scoped.
- **OS account** — system user for the process; host files and signing only.
- **Server** — Forgejo base URL for one instance.
- **Store** — `file` or `keychain` for the registration credential only.
- **Intake** — how bind receives uuid/token: CLI flags and/or TTY no-echo.

```text
(human/UI/API) register runner → uuid + token
bind (flags and/or TTY) → store
  → process uses uuid/token on runner protocol only

FetchTask task
  → job token → step env FORGEJO_TOKEN only
```

## Requirements

**Runner protocol auth.** WHEN the process speaks the runner protocol to server
S, it MUST authenticate only with the stored registration credential for S. It
MUST NEVER use a Forgejo user PAT, password, or OS credentials as
runner-protocol auth. The product MUST NOT require a Forgejo user login to run
one-job or continuous polling. Creating the runner in Forgejo is out-of-band;
the agent binds the issued uuid and token and uses only that for the job loop.

**OS account is not Forgejo auth.** WHICH OS user runs the process MUST NOT
select, replace, or imply Forgejo runner identity.

**Registration before protocol use.** WHEN no registration credential is stored
for S, start SHALL fail as not authenticated. The process MUST NEVER invent a
uuid/token pair.

**Bind intake.** `bind` MUST accept registration uuid and token via CLI flags
and/or TTY no-echo prompts when a flag is omitted and stdin is a TTY. WHEN
stdin is not a TTY and a required secret flag is missing, bind MUST fail usage
(MUST NOT hang waiting for input). Optional `--token-file` MAY supply the token
from a file path. The product MUST NEVER read registration tokens, job tokens,
or the server URL from process environment variables for intake or as stored
registration material. Server S for bind comes from `--server` and/or install
configuration flags/files—not from product env vars.

**Job token from task only.** WHEN constructing step environment, the agent
MUST set `FORGEJO_TOKEN` (and `GITHUB_TOKEN` as required) from the assigned
task’s automatic job token when present. It MUST NEVER use the registration
token as `FORGEJO_TOKEN`.

**Stores.** Support `file` and `keychain` on Linux, Windows, and macOS. Default
store SHALL be `file`. WHEN keychain is requested and unavailable, fail—NEVER
silent fallback to `file`.

**One registration credential per server per install.** WHEN saved for S,
exactly one active registration credential SHALL remain for S. Failed save MUST
leave the prior credential intact. Stored material MUST include `uuid` and
`token`.

**Clear and status.** Clear for S removes the stored registration credential.
Status reports server, store kind, and whether a credential is present without
printing secrets. Only an explicit reveal command may write the registration
token to stdout.

## Consequences

Operators bind runner uuid/token with flags in automation or TTY prompts on a
laptop. Forgejo sees a runner, not a user session. Job steps get `FORGEJO_TOKEN`
from the task. Workflow secrets stay in Forgejo; the agent does not store them
as install auth.

## Alternatives

None.

## Open Questions

None.
