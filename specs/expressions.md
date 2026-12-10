# Expressions

## What

How `forgejo-runner-agent` evaluates Forgejo Actions `${{ }}` expressions when
preparing **run step** fields and related job values on the trusted host.

## Why

Workflow authors use Forgejo Actions expression syntax. The agent must evaluate
those expressions before starting each shell so run steps receive concrete
commands and environment values.

## Where

Every expression-bearing field the agent honors on jobs it executes (run steps
and job-level values those steps need for execution).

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
NOT invent secrets absent from the task.

**Failure on bad expressions.** WHEN evaluation fails for a required field, the
step or job MUST fail; the agent MUST NOT skip interpolation and pass raw
`${{ }}` text to the shell.

**No separate expression language.** The agent implements Forgejo Actions
expression behavior required for run steps. Workflow files MUST NOT use a
product-specific substitute expression syntax.

## Consequences

Authors use standard Actions expressions on `run:` workflows. Unsupported
expression constructs fail; the agent does not claim full parity with every
Forgejo expression edge case beyond run-step execution needs.

## Alternatives

None.

## Open Questions

None.
