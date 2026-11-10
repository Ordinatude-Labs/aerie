# Standing rules

Status: built. §7.15 says a standing rule is an explicit record — "only publish items the human
created; never force-push; never comment without approval; never delete without approval". The record
is `crates/store/src/rules.rs` (migration `0124`), the gate that applies it is
`crates/hub/src/rules.rs`, and every claim below has a test named after it.

A standing rule is the owner's "never do this". It is not a preference, not a policy bundle, and not
a suggestion to the model: it is a row that turns a yes into a no, and the person who wrote it is
named in the refusal.

Parent: [docs/README.md](../README.md).

## The spec, bullet by bullet

| §7.15 / brief bullet | Answer |
|---|---|
| A rule is an explicit record | Built. `standing_rules` holds the name, the scope, the tool pattern, the condition, the owner, and the enabled flag. Nothing is inferred from a model's output. |
| A rule can only ever refuse | Built, and enforced by shape: the table has **no verdict column**. There is no `allow`, no `effect`, no risk class. A caller cannot write a rule that permits. |
| A rule sits where an action is about to run | Built. The gate in `crates/hub/src/tools.rs` answers `Allowed` or `Refused`, and only then is the owner's rule consulted; a match turns `Allowed` into `Refused`. |
| A rule cannot widen | Built. `settle()` has exactly one match arm that changes anything, and it changes `Allowed` into `Refused`. It has no branch that produces `Allowed`, so no argument makes an action run that the gate refused. `a_rule_cannot_turn_a_refusal_into_an_allow` is that sentence as a test. |
| The three scopes | Built. `installation` (the whole hub, no `scope_id`), `squad`, and `bot`. The schema refuses a scoped rule with no scope and an installation rule that claims one. |
| A refusal names the rule and quotes it | Built. The sentence names the rule, its scope, the owner, the pattern and condition exactly as written, and the action that was stopped. |
| Every allowed decision is audited | Built. `rules::audit` writes one `rule.decision` row for every gated action **the gate allowed** and the installation has a rule in scope for, so "no rule matched" is distinguishable from "nobody looked". An action the gate itself refused writes no `rule.decision` row: `apply_rules` returns before the rules are read, because a refusal is already the decision and a rule cannot change it. The privilege event (`privilege.request`, `privilege.decision`) is the record of that refusal. |
| The command line | Built: `aerie-hub standing-rule add|list|enable|disable|remove`. There is no `allow` action, and the parser refuses one. |

## Two globs, and nothing else

`--pattern` is a glob over the **tool name** (`connector_write`, `run_host`, `*`). `--condition` is a
glob over the action as the permission card draws it: an argv joined with spaces, a path, or compact
JSON. An empty condition matches every action of that tool. `*` is the only wildcard, because a rule
is an owner's sentence and not a programming language.

A connector write carries its connector name and the operation as well as the path, so a rule can
tell `DELETE /issues/1` from `POST /issues/1` — a condition that saw only the path would refuse a
comment.

## What is not covered, and said

A rule is evaluated for actions that go **through the gate**. A tool the gate never asks about — a
file read, a workspace write, a board update — has no permission card and no rule surface, so a rule
about one never fires. The examples §7.15 gives are all gated, and widening the gate to cover
ordinary work would make the gate a second policy engine.

A rule is not a grant and not a policy override. It cannot lower a risk class, cover a different
action than the card shows, or stand in for an approval: an R2 or R3 action still needs the person's
grant, and a rule is only read when the gate's own answer was `Allowed` — the rule can turn that
answer into a refusal and nothing else.
