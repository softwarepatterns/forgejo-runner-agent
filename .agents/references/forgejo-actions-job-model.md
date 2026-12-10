---
name: Forgejo Actions job model
description: >
  Job as unit of work, waiting jobs, runs-on labels, REST endpoints to list
  waiting jobs and register runners, task payload is one job.
---

# Forgejo Actions job model

User-facing and server-side model of work units. Docs:
[basic concepts](https://forgejo.org/docs/latest/user/actions/basic-concepts/),
[reference](https://forgejo.org/docs/latest/user/actions/reference/).

## Job

Documented: a **job** is one unit of work handed to a runner. A workflow may
contain many jobs. By default jobs run independently; `needs` orders them.
Each job’s steps run sequentially on one machine; jobs do not share a
workspace with each other.

Server expands workflow-level structure (events, `needs`, matrix, reusable
workflow calls) before a job becomes assignable. The runner receives **one**
job per task.

## runs-on and labels

`jobs.<id>.runs-on` lists label names. Forgejo sends the job only to a runner
that declared all of those labels (see runner protocol reference).

If no online runner has the full set, the job stays **waiting** (UI: Actions
tab). Documented explicitly under `jobs.<job_id>.runs-on` in the reference.

Labels commonly encode OS, arch, image/template, or hardware. Exact meaning of
a label is whatever the runner registration declared (admin guide).

## Steps

- `run:` — shell script on the job environment
- `uses:` — action (remote repo, local path, or `docker://` image)
- `if:`, `continue-on-error`, `timeout-minutes`, `working-directory`, `shell`

Default shell when unset: bash, or sh if bash missing (runner ≥ 8). Host
Windows defaults differ in forgejo-runner host mode (see host-step-shells
reference).

## Automatic token

Per workflow run, Forgejo mints a token exposed as `forgejo.token` /
`FORGEJO_TOKEN` (and `GITHUB_*` aliases). Scoped to the workflow’s repository;
write rules and fork PR restrictions per docs. Not the same as the runner
uuid/token.

## REST: register and inspect (OpenAPI /api/v1)

Forgejo 17 OpenAPI (estate pin shape) includes:

| Method | Path | Role |
|---|---|---|
| POST | `/repos/{owner}/{repo}/actions/runners` | register repo runner (`RegisterRunnerOptions`: name, description, ephemeral) |
| GET | `/repos/{owner}/{repo}/actions/runners` | list runners |
| GET | `/repos/{owner}/{repo}/actions/runners/jobs` | jobs filterable by `labels` query |
| same pattern | `/orgs/{org}/actions/runners...`, `/user/actions/runners...`, `/admin/actions/runners...` | org / user / admin scope |

Legacy `.../registration-token` GET is deprecated since Forgejo 15 in favor of
register endpoints / UI.

`ActionRunJob` includes `runs_on`, `status`, `handle` (attempt identity for
single-task fetch).

Listing waiting jobs by label is how upstream `examples/on-demand/run.sh`
autoscales: poll `.../actions/runners/jobs?labels=...`, filter
`status` contains `waiting`, spin a runner with those labels, `one-job`.

## Registration credential vs management token

- **User/API token** — REST register/list/cancel
- **Runner uuid + token** — runner protocol only (after register response or
  config `server.connections`)
- **Job token** — inside task context for the workflow steps

Forgejo 13+ config uses `server.connections` map (`url`, `uuid`, `token` or
`token_url`). Interactive UI create-runner shows uuid/token to paste.
`forgejo-runner register` is legacy relative to config-file connections in
current docs.

## Sources

- https://forgejo.org/docs/latest/user/actions/basic-concepts/
- https://forgejo.org/docs/latest/user/actions/reference/
- https://forgejo.org/docs/latest/admin/actions/registration/
- https://code.forgejo.org/forgejo/runner/src/branch/main/examples/on-demand/
- OpenAPI: Forgejo instance `/api/v1/swagger` (v17.0.x)
