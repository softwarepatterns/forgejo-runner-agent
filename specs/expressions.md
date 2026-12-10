# Expressions

## What

How `forgejo-runner-agent` evaluates Forgejo Actions `${{ }}` expressions: a
small grammar over a **context tree**, with functions supplied by a **function
registry**.

## Why

Workflow authors use Actions expression syntax in `if:`, `run:`, `env:`, and
related fields. The evaluator must stay small so new functions and contexts are
registry and tree updates, not new languages.

## Where

Every expression-bearing field the agent evaluates when preparing job env, step
env, `if:`, `run:`, `shell`, `working-directory`, action inputs, and similar
fields before a step runs.

## Mental Model

- **Expression** — text inside `${{ }}`, or a bare expression in `if:`.
- **Interpolation** — replacing each `${{ ... }}` in a string with its evaluated
  value.
- **Context tree** — nested maps, lists, and scalars (string, bool, number,
  null). Path access uses `.` (and indexing where lists exist). Roots include at
  least `env`, `secrets`, `vars`, `steps`, `needs`, `matrix`, `inputs`,
  `forgejo` (with `github` as the same data or an alias), and `runner`.
- **Function registry** — map from function name to implementation. The parser
  only sees `name(args)`; it does not hard-code each function’s grammar.
- **Value** — result of evaluation (string, bool, number, null, or structured
  data the functions accept).

Evaluator responsibilities only:

1. Parse the small expression grammar (literals, paths, calls, `!`, `&&`, `||`,
   `==`, `!=`, parentheses).
2. Resolve paths by walking the context tree.
3. Dispatch calls through the function registry.
4. Interpolate templates by evaluating embedded `${{ }}` segments.

## Requirements

**Grammar + registry + tree.** The expression system MUST be implemented as:
(1) one expression grammar, (2) path walk on a context tree, (3) a function
registry. New functions MUST be added by registering implementations. New
context roots MUST be added by placing nodes on the tree. The parser MUST NOT
grow a special-case branch per function or per context name beyond generic path
and call forms.

**Context tree from the job.** BEFORE evaluating expressions for a step, the
agent MUST build a context tree from the task and job state (secrets, vars,
env scopes materialized so far, step outputs, needs/matrix/inputs when present
on the task, forgejo/github fields including token and workspace, runner os and
arch). The agent MUST NOT invent secret values absent from the task.

**Missing paths.** WHEN a context path is missing, evaluation MUST yield an
empty string (Actions-compatible), not a hard error—unless the expression is
otherwise invalid.

**Unsupported functions.** WHEN an expression calls a function not in the
registry, evaluation MUST fail with a clear error. The agent MUST NOT leave raw
`${{ }}` text in scripts or env values.

**Failure on invalid expressions.** WHEN evaluation fails for a required field,
the step or job MUST fail.

**Interpolation sites.** The agent MUST interpolate expressions in at least:
job `env` values, step `if`, `run`, `shell`, `working-directory`, step `env`
values, and action `with` inputs when action steps run.

**Function registry (MUST).** The registry MUST include at least:

| Name | Role |
|---|---|
| `success` | true when the job has not failed |
| `failure` | true when the job has failed (e.g. after continue-on-error) |
| `always` | always true |
| `cancelled` | true when the job was cancelled |
| `contains` | substring or list membership |
| `startsWith` | string prefix |
| `endsWith` | string suffix |
| `format` | `{0}`-style format string |
| `join` | join list or string with separator |
| `toJSON` | JSON serialization |
| `fromJSON` | JSON parse |

**Function registry (MAY).** `hashFiles` MAY be registered when the workspace
can supply files; until registered it MUST fail as unsupported.

**No product-specific syntax.** Workflow files MUST use Forgejo Actions
expression forms only—no alternate expression language.

## Consequences

Authors write normal Actions expressions. Adding `contains` or `needs` is a
registry entry or a context node, not a redesign. Incomplete registry entries
fail closed.

## Alternatives

None.

## Open Questions

None.
