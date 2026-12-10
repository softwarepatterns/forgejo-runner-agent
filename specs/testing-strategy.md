# Testing strategy

## What

How proof for `forgejo-runner-agent` is classified: three sealed levels by
allowed knowledge and allowed dependencies, and which evidence surfaces a test
may read.

## Why

A green suite must mean the shipped binary keeps product promises. Fuzzy labels
(“unit”, “integration”) let tests reach past their boundary and claim coverage
they do not own. Levels that cannot substitute for each other localize failure:
a file contract, a module contract, or the operator-visible product surface.

## Where

Every test written, moved, or classified for this product: sealed-file tests in
source, sealed-module tests under `tests/`, and sealed-application suites under
`e2e/`.

## Mental Model

- **Sealed level** — a test class defined by what it may know and depend on, not
  by a casual label.
- **Sealed file (level 1)** — proves one source file’s contract using only that
  file’s items.
- **Sealed module (level 2)** — proves a module’s public contract if its
  dependencies behave; hermetic; import symmetry applies.
- **Sealed application (level 3)** — proves the shipped binary against external
  surfaces only: CLI, TTY, filesystem effects the operator owns, and a mocked
  runner-protocol peer.
- **Import symmetry** — a sealed-module test may import an outside type only when
  the production module under test already imports that type.
- **Evidence seam** — the only surface a test may assert on for that level.
- **CLI seam** — process argv, exit code, stdout, stderr, and install files the
  operator configures or inspects (config, `data_dir`, credential presence).
- **TTY seam** — interactive bind intake: prompts, no-echo token entry, refusal
  to hang when stdin is not a TTY.
- **Runner-protocol seam** — Connect HTTP JSON paths, headers
  (`x-runner-uuid`, `x-runner-token`), and bodies the agent sends and accepts
  (Declare, FetchTask, UpdateLog, UpdateTask, Ping).
- **Job-effect seam** — workflow-author-visible outcomes: step success/failure,
  workspace side effects from `run:` / supported `uses:`, and secret masking on
  lines reported over the protocol and local stdio.
- **Protocol mock** — a test double of the Forgejo runner-protocol HTTP server
  (Python), not a live Forgejo instance.
- **Shipped binary** — the built `forgejo-runner-agent` executable under test at
  level 3; not an in-process mount of crate modules.

Knowledge decreases by level:

```text
File          ██████████  (private impl in one file)
Module        ██████      (public module API + fakes)
Application   ██          (CLI / TTY / protocol mock / job effects)
```

## Requirements

**Three sealed levels.** Every test MUST occupy exactly one level by location
and imports. Levels MUST NOT substitute for each other. A failing test MUST
name the boundary that leaked; fix that level’s contract, not a different
level’s suite.

| Level | Location | Proves |
|---|---|---|
| Sealed file | `src/**/*.rs` inside `#[cfg(test)]` | This file keeps its contract |
| Sealed module | `tests/` (Rust integration targets) | This module keeps its public contract if dependencies behave |
| Sealed application | `e2e/` (Python only) | The shipped binary keeps product promises on external seams |

**Sealed file.** Level 1 MAY use items in that file (typically `use super::*`)
and external crates. It MUST NOT import sibling modules, spawn the product
binary, open a network client to a protocol peer, or assert behavior owned by
another file. Cross-file scenarios MUST move to sealed module or sealed
application.

**Sealed module.** Level 2 MUST exercise public APIs only, under import
symmetry. It MAY use fakes and local doubles at the module’s real boundaries
(in-memory or temp-dir store, HTTP mock for the protocol client module, temp
workspaces). It MUST be hermetic: no live Forgejo, no dependency on a developer’s
keychain service as the sole proof, no `CARGO_BIN_EXE_*` product-binary spawn as
the primary driver (that is level 3). It MUST NOT make items `pub` solely for
tests. It MUST NOT lock incidental fields; assert stable contract fields only.

**Sealed application.** Level 3 MUST live under `e2e/` and MUST be Python only.
It MUST drive the shipped `forgejo-runner-agent` binary as a process. It MUST
assert only through evidence seams: CLI (exit code, stdout/stderr, operator
files), TTY (bind prompts and non-TTY failure), runner-protocol mock (HTTP JSON
the mock records and returns), and job-effect outcomes those seams expose. It
MUST NOT contain Rust sources or a `Cargo.toml`. It MUST NOT import or depend on
product crates, mount crate source into the test process, or assert on Rust
types, module paths, or internal error enums.

**Python driver and TTY.** Level 3 MUST use Python so suites can allocate and
drive TTYs (pseudo-terminals) for bind intake and related interactive paths, and
so the language wall prevents `use` of product internals. WHEN testing bind
token or uuid intake without flags, the suite MUST drive a TTY. WHEN stdin is
not a TTY and required secret flags are omitted, the suite MUST assert usage
failure without hang.

**Protocol mock, not live Forgejo.** Level 3 MUST mock the runner-protocol HTTP
server with a Python HTTP stack (for example `http.server`, Werkzeug, or
Starlette/FastAPI under a test client or bound local port). Suites MUST point the
agent’s configured server URL at that mock. Level 3 MUST NOT require a live
Forgejo instance, database, or full Actions service. The mock MUST speak the
Connect JSON paths and headers the product uses (Ping, Declare, FetchTask,
UpdateLog, UpdateTask) sufficiently for the scenario under proof. Level 1 and
level 2 MUST NOT require live Forgejo either.

**Evidence seams only.** Tests MUST assert through the seams named for their
level. They MUST NOT use side channels: process memory inspection, private log
scraping as a substitute for CLI or protocol assertions, or internal test-only
hooks that expose module private state to level 3. WHEN a behavior cannot be
observed on a seam, the seam is missing: report it; NEVER invent a side channel
as the permanent proof.

**Reclassification.**

| Symptom | Action |
|---|---|
| Test needs sibling-file or cross-module knowledge | Not level 1 — sealed module (or split the contract) |
| Test imports a type production never imports | Import-symmetry violation — delete or reclassify |
| Test under `tests/` spawns the product binary as primary proof | Move to `e2e/` |
| Test wants live Forgejo | Forbidden — use protocol mock at level 3 or HTTP double at level 2 |
| Rust under `e2e/` or Cargo manifest under `e2e/` | Forbidden — Python only |
| Level 3 asserts Rust types or crate paths | Forbidden — assert CLI, TTY, protocol mock, job effects only |
| Behavior invisible on all seams | Report missing seam; do not add a spy API for tests alone |

**Gate expectations.** Default automated gates MUST run sealed file and sealed
module tests without network access to a real Forgejo host. Sealed application
suites MUST run against the local protocol mock and local binary; they MUST remain
runnable without estate Forgejo credentials.

## Consequences

File and module suites stay fast and hermetic. Application suites pay for
process spawn, PTY control, and a protocol mock, and they are the only place
that may claim operator-visible product behavior end-to-end. Authors cannot
“fix” a product gap by reaching into Rust from e2e. Live Forgejo remains an
operator concern, not a CI dependency.

## Alternatives

**Live Forgejo in CI** — rejected: couples gates to instance availability,
credentials, and non-hermetic job state; protocol mock proves the agent’s side of
the contract.

**Rust-only e2e via `CARGO_BIN_EXE_*`** — rejected as the standing level 3 shape:
Rust e2e is one dependency line from importing product crates and weakening the
wall; Python supplies TTY control and the language barrier. Transitional Rust
process spawns MUST NOT be added as new sealed-application coverage.

**Single “integration” bucket** — rejected: collapses knowledge boundaries and
hides which contract failed.

## Open Questions

None.
