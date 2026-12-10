# forgejo-runner-agent (application)

## Ownership

This README documents **this application** — the `forgejo-runner-agent` binary
crate and its CLI entry point. It does not document the workspace, the shared
specifications, or any other crate.

## Purpose

`forgejo-runner-agent` is the CLI entry for the Forgejo Actions runner agent: a
foreground program that declares labels, claims jobs, and runs steps (`run:`
shells and host-executed `uses:` actions) on a trusted host. This application
crate owns the command-line surface, the install configuration, the registration
credential store, and the process exit status.

## Design

The CLI is built with clap's derive API. It exposes one root command,
`forgejo-runner-agent`, with a global `--config <PATH>` option and six
subcommands: `one-job` (the default when no subcommand is given), `continuous`,
`bind`, `clear`, `status`, and `reveal-token`.

- `bind`, `clear`, `status`, and `reveal-token` operate on the registration
  credential and are implemented. The credential is stored per server in the
  `file` store (`<data_dir>/credentials/<sha256-of-server-url>.json`, mode 0600
  on Unix) or the OS `keychain` store. Selecting `keychain` when the OS store is
  unavailable exits 2 rather than silently falling back to `file`.
- `one-job` loads the config and stored credential, declares the runner labels
  and version, and fetches exactly one task (capacity one). With no task it
  prints `forgejo-runner-agent: no task` to stderr and exits 2; with a task it
  prints `forgejo-runner-agent: task id=<id>` to stderr and runs the job's
  steps (`run:` shells and `uses:` actions, each streamed through masked logs),
  reporting the result. `--wait` polls every two seconds until a task is
  assigned, a `--wait-timeout` fires (exit 2, `no task`), or a shutdown signal
  arrives; `--wait-timeout` accepts a bare number of seconds or a `s`/`m`/`h`
  unit and is ignored without `--wait`. `uses:` actions resolve against
  `default_actions_url` (default `https://data.forgejo.org`), fetch into
  `data_dir/actions/`, and dispatch by `runs.using` (composite, node, docker
  when Docker is available).
- `continuous` declares the labels and version once, then polls and runs jobs
  (capacity one) in a loop until a shutdown signal arrives, exiting 0 on a clean
  shutdown. A job failure is logged to stderr and the loop continues. A shutdown
  signal mid-job kills the current step process tree, reports `Cancelled`, and
  exits 0.

Exit codes are 0 (success, or a clean shutdown in `continuous`), 1 (generic
failure, or one-job cancelled by signal), and 2 (usage, missing or invalid
config, keychain unavailable, no task available in `one-job`, or not
authenticated). Only `reveal-token` writes the token to stdout, and then nothing
else.

The configuration file is TOML:

```toml
server = "https://forgejo.example.com"  # required for clear/status/reveal-token/one-job
data_dir = "/path/to/data"              # directory for the file store and action cache
# store = "file"                        # optional; "file" (default) or "keychain"
labels = ["windows", "amd64"]           # required (non-empty) for one-job
# default_actions_url = "https://data.forgejo.org"  # base for owner/repo@ref actions
# version = "0.1.0"                     # optional; agent version sent in Declare
```

## Requirements

- The binary MUST be named `forgejo-runner-agent`.
- Invoking the binary with no subcommand MUST behave as `one-job`.
- `--help` / `-h` and `--version` / `-V` MUST exit 0.
- `--config` MUST be required for `bind`, `clear`, `status`, and `reveal-token`;
  when missing, the command MUST exit 2 with a message that `--config` is
  required.
- `bind` MUST take `--server` and `--store file|keychain` (default `file`), and
  accept the registration uuid and token through `--uuid` and `--token` flags,
  an optional `--token-file` path, or — when a required value is omitted and
  stdin is a TTY — prompts (`Uuid: ` echoed, `Token: ` with echo disabled).
  Supplying both `--token` and `--token-file` MUST exit 2; a required value
  omitted while stdin is not a TTY MUST exit 2. `bind` does not rewrite the
  config file; it persists the credential keyed by the `--server` flag.
- `clear`, `status`, and `reveal-token` MUST take the server from the config
  file's `server` field.
- `status` MUST print exactly one fact per line — `server=<url>`,
  `store=<kind>`, `credential=present|absent` — and no secrets.
- The token MUST never be printed except by `reveal-token`, which writes the
  token bytes plus a newline and nothing else on stdout.
- The token MUST never be read from environment variables.
- `one-job` MUST require `--config`, a configured `server`, a non-empty `labels`
  list, and a stored registration credential; a missing credential MUST exit 2
  as not authenticated, and a missing or empty `labels` list MUST exit 2 as a
  usage error.
- `one-job` MUST declare the runner version and labels, then fetch one task.
  With no task it MUST print `forgejo-runner-agent: no task` to stderr and exit
  2; with a task it MUST print `forgejo-runner-agent: task id=<id>` to stderr
  and run the job's steps (`run:` and `uses:`), exiting 0 on success and 1 on a
  failed job.
  `--wait` MUST poll until a task is assigned, a `--wait-timeout` fires (exit 2,
  `no task`), or a shutdown signal arrives. `--wait-timeout` MUST accept a bare
  number of seconds or a `s`/`m`/`h` unit; an invalid value MUST exit 2; without
  `--wait` the timeout MUST be ignored.
- `continuous` MUST declare once, then poll and run jobs (capacity one) in a
  loop until a shutdown signal arrives, exiting 0 on a clean shutdown. A job
  failure MUST be logged to stderr and the loop MUST continue.

## Examples

```text
# Show help and subcommands
cargo run -p forgejo-runner-agent -- --help

# Version
cargo run -p forgejo-runner-agent -- -V

# Bind a registration credential (server comes from the --server flag)
cargo run -p forgejo-runner-agent -- -c config.toml bind \
  --server https://forgejo.example.com --uuid <UUID> --token <TOKEN>

# Bind reading the token from a file (uuid still as a flag)
cargo run -p forgejo-runner-agent -- -c config.toml bind \
  --server https://forgejo.example.com --uuid <UUID> --token-file token.txt

# Bind interactively: prompts for uuid (echoed) and token (no echo) on a TTY
cargo run -p forgejo-runner-agent -- -c config.toml bind --server https://forgejo.example.com

# Report server, store kind, and credential presence
cargo run -p forgejo-runner-agent -- -c config.toml status

# Reveal the stored registration token to stdout (explicit reveal only)
cargo run -p forgejo-runner-agent -- -c config.toml reveal-token

# Clear the stored credential for the configured server
cargo run -p forgejo-runner-agent -- -c config.toml clear

# Run one job (default mode): declare + fetch one task, run its run steps
cargo run -p forgejo-runner-agent --

# Run one job, waiting for a task (--wait polls; --wait-timeout bounds the wait)
cargo run -p forgejo-runner-agent -- one-job --wait --wait-timeout 30m

# Poll and run jobs until SIGINT/SIGTERM (exits 0 on a clean shutdown)
cargo run -p forgejo-runner-agent -- continuous
```
