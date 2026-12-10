# AGENTS.md

`forgejo-runner-agent` — Forgejo Actions runner agent on a trusted machine or
VM. Desired product behavior lives under `specs/`.

## Authority

1. **`specs/`** — desired product behavior. Wins product-behavior disputes.
2. **This file** — agent gates, skills, and repo conventions.
3. **`.agents/references/`** — external evidence only; never product law.

## Specs

Agents require explicit user approval of the exact proposed changes before any
specification file under `./specs` is edited. Reviewers are required to verify
specification changes comply with the `spec-driven-design` skill, that all
changes are in the appropriate sections, and that paragraphs are coherent,
compressed, and consistent with the rest of the document.

Reviewers MUST block changes containing product documentation that violates the
`spec-precision` skill. Review every changed specification, README, requirement,
and product document. Block approval for out-of-domain vocabulary, sentences
that do not define or constrain the product, or invented terminology. Require
the author to correct every violation before approval. Do not treat violations
as suggestions or approve with unresolved violations.

Specification commits never mix implementation. Implementation commits never
mix specification changes.

## README and file comments

When editing a README.md file or a file-level comment, agents must maintain
standards equal to or exceeding requirements in the `readme-ownership` skill.
Reviewers are required to verify any changes meet or exceed the skill
requirements, and that paragraphs and examples are coherent and consistent with
the rest of the file.

## External references

Agents require explicit user approval of the exact proposed changes before any
file under `.agents/references/` or its AGENTS.md entry is created, edited,
renamed, or removed. Reviewers are required to verify reference changes comply
with the `external-references` skill: surgical edits only, preservation of
findings and evidence, honest example labels, and exactly one matching AGENTS.md
entry per reference.

## External References

- [Forgejo runner protocol](.agents/references/forgejo-runner-protocol.md)
  — Forgejo Actions runner Connect HTTP API: paths, headers, Register/Declare/FetchTask/UpdateTask/UpdateLog, label matching, offline timing, JSON bodies; distinct from `/api/v1` REST.
- [Forgejo Actions job model](.agents/references/forgejo-actions-job-model.md)
  — Job as unit of work, waiting jobs, runs-on labels, REST endpoints to list waiting jobs and register runners, task payload is one job.
- [Host step shells](.agents/references/host-step-shells.md)
  — Host-mode step execution: default shells per OS, script files, FORGEJO_ENV/OUTPUT/PATH, process group and Windows Job Object teardown, no shared stdin TTY requirement.
