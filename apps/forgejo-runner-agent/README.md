# forgejo-runner-agent (application)

## Ownership

This README documents **this application** — the `forgejo-runner-agent` binary
crate and its CLI entry point. It does not document the workspace, the shared
specifications, or any other crate.

## Purpose

`forgejo-runner-agent` is the CLI entry for the Forgejo Actions runner agent: a
foreground program that declares labels, claims jobs, and runs `run:` steps on a
trusted host. This application crate owns the command-line surface, the install
configuration, the registration credential store, and the process exit status.

## Design

The CLI is built with clap's derive API. It exposes one root command,
`forgejo-runner-agent`, with a global `--config <PATH>` option and six
subcommands: `one-job` (the default when no subcommand is given), `continuous`,
`bind`, `clear`, `status`, and `reveal-token`.

- `bind`, `clear`, `status`, and `reveal-token` operate on the registration
  credential and are implemented. The credential is stored per server in the
  `file` store (`<data_dir>/credentials/<sha256-of-server-url>.json`, mode 0600
  on Unix). The `keychain` store kind is recognized but not implemented;
  selecting it exits 2 rather than silently falling back to `file`.
- `one-job` and `continuous` are stubs that write one line to stderr and exit 1
  until job execution is implemented.

Exit codes are 0 (success), 1 (generic failure / not implemented), and 2
(usage, missing or invalid config, or `keychain` requested while unimplemented).
Only `reveal-token` writes the token to stdout, and then nothing else.

The configuration file is TOML:

```toml
server = "https://forgejo.example.com"  # required for clear/status/reveal-token
data_dir = "/path/to/data"              # directory for the file store
# store = "file"                        # optional; "file" (default) or "keychain"
```

## Requirements

- The binary MUST be named `forgejo-runner-agent`.
- Invoking the binary with no subcommand MUST behave as `one-job`.
- `--help` / `-h` and `--version` / `-V` MUST exit 0.
- `--config` MUST be required for `bind`, `clear`, `status`, and `reveal-token`;
  when missing, the command MUST exit 2 with a message that `--config` is
  required.
- `bind` MUST take `--server`, `--uuid`, and `--token` as flags, with optional
  `--store file|keychain` defaulting to `file`. `bind` does not rewrite the
  config file; it persists the credential keyed by the `--server` flag.
- `clear`, `status`, and `reveal-token` MUST take the server from the config
  file's `server` field.
- `status` MUST print exactly one fact per line — `server=<url>`,
  `store=<kind>`, `credential=present|absent` — and no secrets.
- The token MUST never be printed except by `reveal-token`, which writes the
  token bytes plus a newline and nothing else on stdout.
- The token MUST never be read from environment variables.
- `one-job` and `continuous` MUST print `forgejo-runner-agent: not implemented:
  <subcommand>` to stderr and exit 1.

## Examples

```text
# Show help and subcommands
cargo run -p forgejo-runner-agent -- --help

# Version
cargo run -p forgejo-runner-agent -- -V

# Bind a registration credential (server comes from the --server flag)
cargo run -p forgejo-runner-agent -- -c config.toml bind \
  --server https://forgejo.example.com --uuid <UUID> --token <TOKEN>

# Report server, store kind, and credential presence
cargo run -p forgejo-runner-agent -- -c config.toml status

# Reveal the stored registration token to stdout (explicit reveal only)
cargo run -p forgejo-runner-agent -- -c config.toml reveal-token

# Clear the stored credential for the configured server
cargo run -p forgejo-runner-agent -- -c config.toml clear

# Run one job (default mode; exits 1 until implemented)
cargo run -p forgejo-runner-agent --

# Run one job, waiting for a task (exits 1 until implemented)
cargo run -p forgejo-runner-agent -- one-job --wait --wait-timeout 30m

# Poll until shutdown (exits 1 until implemented)
cargo run -p forgejo-runner-agent -- continuous
```
