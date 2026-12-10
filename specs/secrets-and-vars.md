# Secrets and variables

## What

How `forgejo-runner-agent` receives Forgejo Actions **secrets** and
**variables** for a job, uses them in run-step setup, and protects secret
values, including **auto-masking** every known secret value in logs.

## Why

Forgejo stores and resolves workflow secrets and variables. The agent must not
add a second secret store, must not treat them as runner registration
credentials, and must not write secret values in cleartext to local
stdout/stderr or Forgejo job logs.

## Where

Every job the agent executes: task intake, expression evaluation, step
environment construction, log streaming to the terminal and to Forgejo, and
end-of-job release of in-memory job material.

## Mental Model

- **Secrets** — key/value map Forgejo stores encrypted and resolves for this
  job; delivered on the runner-protocol **task** as `secrets`. Workflow access:
  `${{ secrets.NAME }}`.
- **Variables** — non-secret key/value configuration Forgejo stores and resolves
  for this job; delivered on the task as `vars`. Workflow access:
  `${{ vars.NAME }}`.
- **Job token** — automatic `FORGEJO_TOKEN` / `forgejo.token` on the task; not a
  settings secret, but a secret **value** for masking; must not be stored as
  install registration material (see authentication specification).
- **Registration credential** — runner uuid/token; durable install auth only;
  never merged into the job `secrets` map or step `FORGEJO_TOKEN`.
- **Mask set** — secret strings the agent must redact in logs for this job (at
  least every value from the task `secrets` map and the job token when present).

```text
FetchTask
  → task.secrets / task.vars (and job token in context)
  → memory only for this job
  → expressions + step env
  → logs: mask all mask-set values (local + Forgejo)
  → job end: drop maps from memory
```

## Requirements

**Task is the only source.** WHEN running a job, the agent MUST use the
`secrets` and `vars` maps from the assigned task as the sole source of Actions
secrets and variables for that job. It MUST NOT load secrets from a separate
product secret store, install config, or process environment as a substitute
for the task maps.

**No durable job secrets.** The agent MUST NOT persist task `secrets` or the job
token in the registration store, release artifacts, or other durable install
state. Hold in memory for the job only; MUST clear when the job finishes or the
process exits.

**Empty maps are valid.** WHEN Forgejo sends empty `secrets` (for example
restricted pull-request jobs), the agent MUST run with those empty maps and MUST
NOT fill secrets from local data.

**Expression and env use.** The agent MUST make task secrets and variables
available to expression evaluation and to run-step setup per Forgejo Actions
rules for those contexts. It MUST NOT inject the entire secrets map into every
step environment when the workflow did not require those values.

**Auto-mask all secret values.** WHILE logging for a job (foreground
stdout/stderr and runner-protocol job logs), the agent MUST mask every value in
the mask set: at least each value from the task `secrets` map and the job token
when present. Masking MUST apply so those substrings do not appear in cleartext
in log lines. Variables are not required to be masked unless their values also
appear in the mask set.

**Registration token never in steps.** The agent MUST NEVER place the
registration token into step environment as `FORGEJO_TOKEN`, as a secrets map
entry, or via other secret injection into steps.

**No secret debug dumps.** The agent MUST NOT write full task payloads, full
`secrets` maps, or unmasked secret values to local logs.

**Workspace files.** Files a step writes under the workspace MAY contain secrets
if the workflow wrote them. The agent does not encrypt workspace files. Workspace
cleanup policy (when defined) MUST assume prior jobs may have left sensitive
files on a host that retains disk across jobs.

**Trust boundary.** Secrets protection assumes a trusted host and trusted
workflow authors for that runner scope. The agent does not isolate secrets
between jobs beyond process boundaries and log masking on a shared OS user.

## Consequences

Operators configure secrets and variables only in Forgejo. The agent uses the
task maps, masks secret values in all logs, and drops them after the job.
Registration uuid/token remains the only durable Forgejo credential on the
install. Values stored as variables in Forgejo are not auto-masked; sensitive
values must be secrets.

## Alternatives

None.

## Open Questions

None.
