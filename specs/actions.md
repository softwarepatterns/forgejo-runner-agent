# Actions (`uses:`)

## What

How `forgejo-runner-agent` resolves and runs Forgejo Actions **action steps**
(`uses:`) on the trusted host using host tools (git, node, docker).

## Why

Authors point workflows at reusable actions. The agent must fetch action code
into a stable cache and run composite, JavaScript, or Docker actions without an
LXC job backend—keeping extension simple: resolve, fetch, read `action.yml`,
dispatch by `runs.using`.

## Where

Every workflow step with `uses:` on a job this agent executes.

## Mental Model

- **Action reference** — `uses:` value: `owner/repo@ref`, absolute git URL
  `@ref`, `./relative/path`, or `docker://image`.
- **Default actions URL** — install config base used to expand `owner/repo@ref`
  (same role as Forgejo `DEFAULT_ACTIONS_URL`).
- **Action cache** — under the install `data_dir/actions/…`, keyed by canonical
  source and ref (commit SHA when resolved). Scratch downloads MAY use the OS
  temp directory, then move into the cache.
- **action.yml** — action metadata (`name`, `inputs`, `runs`, …).
- **Composite action** — `runs.using: composite`; nested steps run on the same
  step engine (run + uses) with a depth limit.
- **JavaScript action** — `runs.using: node16` / `node20` / `node24` (or
  equivalent); host `node` executes `runs.main`.
- **Docker action** — `runs.using: docker` or `uses: docker://…`; host Docker
  context builds/runs the image with the workspace mounted.
- **Action runner** — plug-in path per kind (composite | node | docker), not a
  separate agent product.

## Requirements

**Resolve references.** The agent MUST resolve:

- `owner/repo@ref` → `{default_actions_url}/owner/repo` at `ref`
- `https://host/owner/repo@ref` (or other absolute git URL) at `ref`
- `./path` → path under the job workspace
- `docker://image` → Docker image reference

**default_actions_url.** Install config MUST allow `default_actions_url`. WHEN
absent, the agent MUST use a documented default suitable for Forgejo Actions
(for example the instance’s usual public actions host). It MUST NOT read this
from a secret env channel.

**Fetch into data_dir.** Remote actions MUST be fetched with host **git** into
`data_dir/actions/…` (durable cache). OS temp MAY hold partial downloads only
until placed in the cache. Local `./` actions MUST NOT require a network fetch.

**Read action.yml.** After fetch, the agent MUST load `action.yml` or
`action.yaml` from the action root.

**Composite.** WHEN `runs.using` is composite, the agent MUST run nested steps
with the same job step engine. Nested `uses:` MUST recurse with a maximum depth
(MUST be finite; recommended default depth 5). Depth exceeded MUST fail the
step.

**JavaScript.** WHEN `runs.using` is a supported node runtime, the agent MUST
invoke host **node** on `runs.main` with inputs from `with:` (after expression
evaluation) and the materialized env scopes. WHEN `node` is missing on PATH,
the step MUST fail clearly.

**Docker.** WHEN the action is Docker-based (`using: docker` or
`docker://…`), the agent MUST use the host **Docker context** (`docker` CLI /
`DOCKER_HOST`). WHEN no working Docker context is available, the step MUST fail
clearly—NEVER start dockerd. Workspace MUST be available to the container as
the job workspace mount; registration credentials MUST NOT be mounted into
containers.

**Inputs.** `with:` values MUST be expression-interpolated and passed per
action metadata (env / args as `action.yml` defines).

**Token.** Action processes MAY receive the job token as Actions expects
(`FORGEJO_TOKEN` / `GITHUB_TOKEN`). They MUST NEVER receive the runner
registration token.

**Host tools.** git is required for remote non-docker actions. node is required
for JavaScript actions. docker is required for Docker actions. The agent binary
does not bundle those tools.

**Failure.** Unsupported `runs.using` values and failed fetches MUST fail the
step or job with a clear error—not skip silently.

## Consequences

Normal workflows can `uses: actions/checkout@…` and other composite/JS actions
when git/node exist on the VM. Docker actions work only where operators expose
Docker to the agent user. Action code lives under `data_dir`, not as a second
runner product. Trusted-host rules still apply: actions run as the agent OS
user.

## Alternatives

None.

## Open Questions

None.
