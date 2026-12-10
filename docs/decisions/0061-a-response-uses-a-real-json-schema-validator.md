# 0061: A connector response and a subtask output use a real JSON Schema validator

Status: draft. Built in the schema-validator step.

Parent: [docs/README.md](../README.md).

## Context

A connector's `response_schema` and a subtask's `output_schema` promised JSON Schema and checked a
hand-rolled subset. The subset read `type`, `required`, `properties`, and `items`. It ignored
`enum`, `format`, `allOf`, `oneOf`, `anyOf`, `additionalProperties`, numeric and string bounds, and
tuple-form `items`. A schema that said `{"enum":["open","closed"]}` accepted `"deleted"`, and a
schema that said `{"minimum":1}` accepted `0`. A schema was also checked by re-implementing a small
walker in two places, so the connector and the subtask could drift apart.

[ADR 0048](0048-one-dependency-is-pinned-to-a-revision.md) makes dependency policy part of a
decision. `deny.toml` allows only crates.io sources except the one pinned sqlx revision, denies
wildcards, and allows the MIT licence. A validator must arrive through that policy, not around it.

## Decision

**The dialect is JSON Schema draft 2020-12.** This is the current draft, it has the clearest
vocabulary for the keywords a connector or a subtask uses, and the chosen crate implements it.
A schema without `$schema` is read as 2020-12. A schema that names another draft is refused when it
is written, rather than silently read under the wrong rules.

**The validator is the `jsonschema` crate, version 0.65, with default features off.** It is on
crates.io and its licence is MIT. One transitive crate, `borrow-or-share` through `fluent-uri` and
`referencing`, is MIT-0, so `deny.toml` now allows MIT-0 as well: it is OSI-approved and less
restrictive than MIT. Default features are off because they add an HTTP and file retriever for
remote `$ref`; the hub has no reason to read a schema from the network. The crate is a normal
versioned dependency, not a second git source: ADR 0048's one-revision exception stays the only git
entry, and no new advisory or wildcard is introduced.

**One module owns the rule.** `crates/hub/src/schema.rs` parses and compiles a schema, checks a
response body, and answers whether a parsed subtask answer matches. The connector's write path, the
signed adapter's install path, the command-line add path, the response path, and the subtask's
schema check all call it. The old subset walkers are deleted rather than kept as a second opinion.

**A schema is checked when it is written.** `validate_schema` refuses text that is not JSON, a
document that is not a valid 2020-12 schema, and a document that names another draft. Each refusal
is a distinct sentence at the desk, so a typo never becomes a failed call later. A subtask's
`output_schema` is parsed by the store at its write; the runner uses the same validator for the
answer.

**A value is checked before it is stored.** `check` validates a response body against the compiled
schema and names the failing path, such as `$.items[0].id`. The request row stores the answer and
the state `failed` when the check fails, and the call returns the refusal. A subtask whose answer
does not match still escalates once to the parent model, as it did before.

**An empty schema accepts.** An empty or whitespace-only schema text means "no check", and the body
need not be JSON. An empty object schema `{}` accepts every JSON value, as the draft says. This
keeps the old behaviour that an omitted schema never fails a response or a subtask.

## What stays refused

- **A remote `$ref`.** A reference to an HTTP or file document is not fetched, and the schema that
  needs one is refused when it is written. A local `$ref` into `$defs` resolves normally.
- **Another draft.** `$schema` naming draft 4, 6, 7, or 2019-09 is refused. Only the four 2020-12
  spellings (https or http, with or without a trailing `#`) are accepted.
- **`format` as an assertion.** Draft 2020-12 treats `format` as an annotation by default. The
  validator is not asked to assert it, so an unknown or future format never fails a response.
- **An unknown keyword.** JSON Schema treats an unknown keyword as an annotation. The validator
  ignores it rather than refusing the schema, because refusing would make a newer schema unusable.

## Consequences

- A connector or a subtask can use `enum`, `const`, `allOf`/`anyOf`/`oneOf`, `not`, numeric and
  string bounds, `pattern`, `additionalProperties`, `contains`, `prefixItems`, and the rest of the
  draft. A schema says what it means.
- A response that the schema forbids is now a failed request. An installation whose old schema
  relied on a keyword being ignored may see a response refused that it used to accept. That is the
  point of the change, and it is a behaviour change, not a defect.
- A schema with a remote reference or a different draft is refused at write time. The operator
  writes a draft 2020-12 schema with local definitions, or uses the connector without a schema.
- The hub gains one dependency and its transitive crates, and the licence allow list gains MIT-0 for
  one of them. `cargo deny` checks the licence, the source, the wildcard rule, and the advisory set
  on every gate.
- The subtask's escalation rule and its sentences are unchanged. Only the match test is stronger.

## Alternatives considered

- **Keep the hand-rolled subset and add keywords.** Rejected: it is a second JSON Schema
  implementation, and every keyword added is another place to be wrong. The connector and subtask
  already had two copies.
- **Use a smaller validator with one draft.** Rejected: the chosen crate supports 2020-12, has no
  unsafe requirement, and its licence and source already pass the policy. A smaller crate would
  still need the same dependency review.
- **Fetch remote `$ref`.** Rejected: the hub would read a schema from the network while writing a
  connector row, and a schema would become a second outbound request path. Local references cover
  reuse.
- **Validate `format`.** Rejected: 2020-12 makes it an annotation, and asserting every format would
  refuse a value the draft accepts.
- **Treat `{}` like an empty text and accept non-JSON.** Rejected: an object schema is a JSON
  Schema, and a JSON Schema validates JSON values. A connector that wants to accept any body omits
  the schema.

## References

- [§7.49.291 A connector is an interface, not a GitHub integration](../plan/implementation-plan.md#749291-a-connector-is-an-interface-not-a-github-integration)
- [§7.49.334 A connector carries operations, and six adapters ship](../plan/implementation-plan.md#749334-a-connector-carries-operations-and-six-adapters-ship)
- [operations/connectors.md](../operations/connectors.md)
- `crates/hub/src/schema.rs`
- [ADR 0048: one dependency is pinned to a revision](0048-one-dependency-is-pinned-to-a-revision.md)
