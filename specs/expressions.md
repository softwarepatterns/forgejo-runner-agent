# Expressions

## What

How `forgejo-runner-agent` evaluates Forgejo Actions `${{ }}` expressions when
preparing **run step** fields and related job values on the trusted host.

## Why

Workflow authors use the same expression syntax as Forgejo Actions. The agent
must interpolate scripts and conditions before starting each shell so run steps
see concrete commands and env values.

## Where

Every expression-bearing field the agent honors on jobs it executes (run steps
and the job-level inputs those steps depend on for execution).

## Mental Model

- **Expression** — a `${{ ... }}` form (or implicit expression in `if:`)
  evaluated by the agent before or during step setup.
- **Context** — named objects available inside expressions (`env`, `secrets`,
  `vars`, `forgejo` / `github`, `steps`, `needs`, `inputs`, `runner`, `matrix`
  when present on the task).
- **Interpolation** — replacing expressions in a string field with evaluated
  results before the shell starts.

## Requirements

**Interpolate run step fields.** BEFORE starting a run step’s shell, the agent
MUST evaluate expressions in that step’s `run`, `shell`, `working-directory`,
`env`, and `if` (and `continue-on-error` / `timeout-minutes` when set as
expressions) using the contexts available for that step.

**Contexts from the task.** The agent MUST supply expression contexts from the
assigned task and prior steps of this job (including `secrets` and `needs`
outputs from the task payload, and `steps` outputs accumulated so far). It MUST
NOT invent server-side secrets absent from the task.

**Failure on bad expressions.** WHEN evaluation fails for a required field, the
step or job MUST fail; the agent MUST NOT skip interpolation and pass raw
`${{ }}` text to the shell as a silent fallback.

**No separate expression language.** The agent implements Forgejo Actions
expression behavior needed for run steps—NEVER a product-specific substitute
syntax in workflow files.

## Consequences

Authors write normal Actions expressions on `run:` workflows. Full parity with
every Forgejo expression edge case is not claimed beyond what run-step execution
requires; unsupported constructs fail closed.

## Alternatives

None.

## Open Questions

None.
