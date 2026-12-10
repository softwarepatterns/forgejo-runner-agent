---
name: Host step shells
description: >
  Host-mode step execution: default shells per OS, script files,
  FORGEJO_ENV/OUTPUT/PATH, process group and Windows Job Object teardown,
  no shared stdin TTY requirement.
---

# Host step shells

How **forgejo-runner** (upstream) runs `run:` steps on the **host** backend.
Implementation under `code.forgejo.org/forgejo/runner` `act/` (fork of act).
Useful as external behavior to match for workflow compatibility.

## Not a TTY session

`HostEnvironment.exec` (`act/container/host_environment.go`):

- `cmd.Stdin = nil`
- stdout and stderr both go to the same writer (merged log stream)
- Working directory must exist and be a directory
- Environment is an explicit `[]string` list built by the runner, not a login
  shell profile

`OpenPty` is implemented on Linux via `creack/pty`; Windows returns
unsupported. Host steps do not require a PTY.

## Script file + interpreter

`act/runner/step_run.go`:

1. Interpolate `run:` with the expression engine.
2. Write a script file under the act path (`workflow/<n>.sh` / `.ps1` / `.cmd`
   / …).
3. Expand `shell` alias to a command line with `{0}` = script path.
4. Execute that argv via `HostEnvironment`.

Alias map (aligned with GitHub Actions ScriptHandlerHelpers):

| shell | command line |
|---|---|
| `bash` / default unix | `bash --noprofile --norc -e -o pipefail {0}` |
| `sh` | `sh -e {0}` |
| `pwsh` | `pwsh -command . '{0}'` |
| `powershell` | `powershell -command . '{0}'` |
| `cmd` | `cmd /D /E:ON /V:OFF /S /C "CALL "{0}""` |
| `python` | `python {0}` |
| `node` | `node {0}` |

PowerShell scripts get prepended
`$ErrorActionPreference = 'stop'` and appended
`if ((Test-Path -LiteralPath variable:/LASTEXITCODE)) { exit $LASTEXITCODE }`.
`cmd` scripts get `@echo off` prepended.

### Default when shell unset (host only)

```text
Unix:    bash if on PATH, else sh
Windows: pwsh if on PATH, else powershell
```

Inside containers, upstream may probe bash vs sh via a small script instead.

## Between-step state (public contract)

Documented env paths (Forgejo Actions reference — also `GITHUB_*` aliases):

| Variable | Role |
|---|---|
| `FORGEJO_ENV` | append `KEY=value` lines → applied to later steps’ environment |
| `FORGEJO_OUTPUT` | append `KEY=value` (or multiline delimiter form) → `steps.id.outputs` |
| `FORGEJO_PATH` | append directory paths → extended PATH for later steps |
| `FORGEJO_WORKSPACE` | job work directory |
| `FORGEJO_TOKEN` | job-scoped API token |

Documented: these files are **unique per step**. The runner reads them after
the step; the next step is a **new process** with a rebuilt env. Shell-local
`export` / `cd` without writing these files does not persist.

`HostEnvironment` reports `runner.os` / `runner.arch` using GitHub’s names
(`Linux`/`Windows`/`macOS`, `X64`/`ARM64`/…). Unknown GOOS/GOARCH →
`undefined`. Windows env lookup is case-insensitive.

## Process tree teardown

`act/common/cmdgroup.go` (Unix): `Setpgid: true`; cancel sends `SIGKILL` to
`-pgid` (entire group).

`act/common/cmdgroup_windows.go`: `CREATE_NEW_PROCESS_GROUP |
CREATE_SUSPENDED`, assign to a **Job Object**, resume thread; cancel
`TerminateJobObject` then kill process. Avoids children escaping before job
assignment (race).

This is why a step’s background children can be reaped on timeout/cancel if
they stay in the group/job.

## Logging

Step output is line-oriented (`act/common/line_writer.go`). Reporter hooks mask
secret values before send (`UpdateLog` rows with timestamps). Upstream prefixes
runner-generated lines distinctly from raw step output in local formatting.

## Related env for Actions runtime

Host runner sets (among others) `ACTIONS_RUNTIME_URL` /
`ACTIONS_RUNTIME_TOKEN` for artifact APIs, optional `ACTIONS_CACHE_URL`,
`FORGEJO_ACTIONS=true`. Exact URLs come from instance address + task context.

## Sources

- https://code.forgejo.org/forgejo/runner/src/branch/main/act/container/host_environment.go
- https://code.forgejo.org/forgejo/runner/src/branch/main/act/runner/step_run.go
- https://code.forgejo.org/forgejo/runner/src/branch/main/act/common/cmdgroup.go
- https://code.forgejo.org/forgejo/runner/src/branch/main/act/common/cmdgroup_windows.go
- https://forgejo.org/docs/latest/user/actions/reference/ (shell, env, contexts)
