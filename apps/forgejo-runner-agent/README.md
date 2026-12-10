# forgejo-runner-agent (application)

## Ownership

This README documents **this application** — the `forgejo-runner-agent` binary
crate and its CLI entry point. It does not document the workspace, the shared
specifications, or any other crate.

## Purpose

`forgejo-runner-agent` is the CLI entry for the Forgejo Actions runner agent: a
foreground program that declares labels, claims jobs, and runs `run:` steps on a
trusted host. This application crate owns the command-line surface and the
process exit status.

## Design

The CLI is built with clap's derive API. It exposes one root command,
`forgejo-runner-agent`, with a global `--config <PATH>` option and six
subcommands: `one-job` (the default when no subcommand is given), `continuous`,
`bind`, `clear`, `status`, and `reveal-token`. Until the runner protocol and job
execution are implemented, every command is a stub that writes one line to
stderr and exits 1.

## Requirements

- The binary MUST be named `forgejo-runner-agent`.
- Invoking the binary with no subcommand MUST behave as `one-job`.
- `--help` / `-h` and `--version` / `-V` MUST exit 0.
- Each stub command MUST print `forgejo-runner-agent: not implemented:
  <subcommand>` to stderr and exit 1.

## Examples

```text
# Show help and subcommands
cargo run -p forgejo-runner-agent -- --help

# Version
cargo run -p forgejo-runner-agent -- -V

# Run one job (default mode; exits 1 until implemented)
cargo run -p forgejo-runner-agent --

# Run one job, waiting for a task
cargo run -p forgejo-runner-agent -- one-job --wait --wait-timeout 30m

# Poll until shutdown
cargo run -p forgejo-runner-agent -- continuous
```
