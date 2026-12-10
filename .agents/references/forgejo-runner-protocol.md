---
name: Forgejo runner protocol
description: >
  Forgejo Actions runner Connect HTTP API: paths, headers,
  Register/Declare/FetchTask/UpdateTask/UpdateLog, label matching,
  offline timing, JSON bodies; distinct from `/api/v1` REST.
---

# Forgejo runner protocol

External protocol between Forgejo Server and a runner process. Schema lives in
`code.forgejo.org/forgejo/actions-proto` (`runner.v1`, `ping.v1`). Server
handlers (Forgejo v17.0 branch): `routers/api/actions/`, mount in
`routers/init.go`.

## Two HTTP surfaces

| Surface | Base | Caller |
|---|---|---|
| REST (OpenAPI) | `/api/v1/...` | humans, CLIs, workflows |
| Runner protocol | `/api/actions/...` | runners only |

Documented: [Forgejo Actions administrator guide](https://forgejo.org/docs/latest/admin/actions/).

Observed (estate instance, Connect JSON):

```bash
curl -sS -X POST \
  'https://forgejo.softwarepatterns.com/api/actions/ping.v1.PingService/Ping' \
  -H 'Content-Type: application/json' \
  -d '{"data":"probe"}'
# HTTP 200 application/json  body: {"data":"Hello, probe!"}

curl -sS -X POST \
  'https://forgejo.softwarepatterns.com/api/actions/runner.v1.RunnerService/Declare' \
  -H 'Content-Type: application/json' \
  -H 'x-runner-uuid: 00000000-0000-4000-8000-000000000000' \
  -d '{}'
# HTTP 401 application/json
# {"code":"unauthenticated","message":"unregistered runner"}
```

JSON field names are proto JSON names (camelCase), e.g. `tasksVersion`.

## Mount and RPCs

Server mounts Connect handlers under prefix `/api/actions` (also
`/api/actions_pipeline` for artifacts pipeline related routes).

`RunnerService` (`proto/runner/v1/services.proto`):

- `Register` — create runner from registration token; returns uuid + token
- `Declare` — push runner version + labels before fetch
- `FetchTask` / `FetchSingleTask` — claim work
- `UpdateTask` — step/job state + outputs
- `UpdateLog` — log rows with ack index
- `UpdateStepSummary` — step markdown summaries

`PingService`: `Ping` for connectivity.

## Authentication headers

Interceptor (`routers/api/actions/runner/interceptor.go`):

- `x-runner-uuid`
- `x-runner-token`
- optional `x-runner-request-key` (idempotent fetch recovery)

`Register` is exempt from uuid/token auth (uses registration token in body).
Other methods look up runner by uuid and compare token hash. Each call updates
`last_online`; `UpdateTask` / `UpdateLog` also update `last_active`.

## Offline timing

`models/actions/runner.go` (v17.0):

- `RunnerOfflineTime = time.Minute` — no poll within one minute ⇒ offline
- `RunnerIdleTime = 10 * time.Second`

## Label matching (server)

When assigning a task (`services/actions/task.go` → `CreateTaskForRunner`):

1. Load waiting jobs in runner scope (global / owner / repo).
2. Pick first job where `job.ItRunsOn(runner.AgentLabels)`.

`ItRunsOn` (`models/actions/run_job.go`):

```text
labelSet(runner labels).IsSubset(job.RunsOn)
```

Empty runner labels or empty `runs_on` ⇒ no match. Job must have **all** of its
`runs_on` labels present on the runner (runner may declare extra labels).

Labels on the runner are stored from `Declare` / registration (`AgentLabels`).

## FetchTask behavior

- Client sends `tasksVersion` (and optional `taskCapacity`).
- If version matches server, server may return no task without picking.
- On assign: job → running, task row created, secrets/context/vars/needs loaded
  into `Task` message. **Claim and execute are one assignment** — the job is
  running once the task is returned.
- `requestKey` recovers tasks if the HTTP call failed after server assign.
- Ephemeral runners: at most one job; deleted after terminal result.

`FetchSingleTask` may pass `handle` to request a specific job attempt (Forgejo
≥ 15). Upstream CLI: `forgejo-runner one-job --handle ...` (`--wait` retries).

## Task message (execution input)

From `messages.proto` `Task`:

- `id` — task id
- `workflowPayload` — expanded YAML for **this job only**
- `context` — github/forgejo-style context struct
- `secrets`, `vars`, `needs` (prior job outputs + results)

Upstream runner rejects payloads that parse to more than one job id
(`internal/app/run/workflow.go` `generateWorkflow`).

## Upstream runner poll loop (reference implementation)

`code.forgejo.org/forgejo/runner` `internal/app/poll/poller.go`: rate-limited
`FetchTask`, capacity, request-key rotation on success; `runner.Run` executes;
reporter sends logs/status.

## Official binary support

Runner README: supported/tested **Linux amd64 and arm64**. Release assets across
sampled tags are Linux-only. Windows tracked as incomplete; macOS not listed as
supported. License: GPL-3.0-or-later. Pin versions; do not trust
`data.forgejo.org` “latest” as the only channel (can lag `code.forgejo.org`).

## Sources

- https://code.forgejo.org/forgejo/actions-proto
- https://code.forgejo.org/forgejo/runner
- https://forgejo.org/docs/latest/admin/actions/
- https://forgejo.org/docs/latest/admin/actions/registration/
- https://forgejo.org/docs/latest/admin/actions/configuration/
- Forgejo v17.0 source: `routers/api/actions/`, `services/actions/task.go`,
  `models/actions/run_job.go`, `models/actions/runner.go`
