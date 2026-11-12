# Projects

Status: repositories, daily budgets, attribution, and the refusal are built. The team features
in §7.45 — shared projects, membership, review workflows — are Version 2 and are not built.

A project is the name work is attributed to. An API key can be bound to one, a request can name
one with `X-Project`, and the hub charges what the request costs to it.

Parent: [docs/README.md](../README.md).
Plan: [§7.44 and Phase 5](../plan/implementation-plan.md).

## Create one

```bash
aerie-hub --data-dir /var/lib/aerie project add acme
aerie-hub --data-dir /var/lib/aerie project bind acme --key <key-id>
```

`project add` prints the name and the identifier. The name is what a header carries, so it holds
letters, digits, `-`, and `_` only, and a name a header cannot carry is refused rather than
mangled.

## Name a repository and a budget

```bash
aerie-hub --data-dir /var/lib/aerie project set acme \
  --repository https://example.test/acme/repo \
  --calls-per-day 40 --tokens-per-day 200000
```

A field that is left out is cleared, which is how a cap is removed. A budget is a UTC day and
both caps are optional: a project with neither is unbounded. Zero is refused, because a project
that may make no call cannot be told apart from one that is switched off.

## Read one

```bash
aerie-hub --data-dir /var/lib/aerie project show acme
```

    name	acme
    id	6b0f...
    repository	https://example.test/acme/repo
    calls today	12 of 40
    tokens today	48000 of 200000
    criteria	3

`project list` prints one line per project with the same fields, in name order, so a script can
read it.

## What the budget does

- The check runs before the model is reached, so a refused request spends nothing.
- The call that crosses a cap is allowed and the next one is not. The count is on the spend so
  far, which is the only honest answer: the cost of the next call is not known until it is made.
- A refusal is `402` with the project's name in the message. It names the project because the
  answer to "who do I ask" is the owner and a retry is another paid call.
- A streamed reply carries no `usage` from the provider, so it is charged one call and no
  tokens. The hub does not tokenize: a count the provider disagrees with is a budget that
  cannot be reconciled.
- The count is the provider's own `usage` object. A provider that reports none charges the call
  and no tokens.

## Attribution

- A key bound to a project attributes every request it makes to that project, and an `X-Project`
  header naming another is refused.
- A key with no binding may name any project that exists; a name no project holds is refused
  rather than ignored.
- Both API modes attribute: the planner path and the pass-through proxy. Row 104 in
  [§7.49.2](../plan/implementation-plan.md) is the defect where the proxy did neither.
- The project reaches the `api.request` audit row, and the spend reaches `project_usage`.

## Capabilities the scope does not give

A project is an accounting and attribution boundary, not a permission boundary. It does not
widen a key's model scope, its machine scope, or the policy gate. An approval still needs the
owner, and a bounded budget does not make an R2 action an R1 one.

## What a project is for

A project may declare the kinds of work it accepts, and a request may say what kind it is:

```bash
aerie-hub --data-dir /var/lib/aerie project set acme --category change --category review
```

A request states its own category in `X-Aerie-Category` beside `X-Project`. A project that declares
nothing accepts anything, because no claim is not a claim. A request whose category the project does
not declare is a **misfit**: the hub writes a question and parks the request until a person answers
it in the window. The answers are continue once, always allow
this category here, switch to another project, deny, and cancel; the default is cancel. A key bound to
a project cannot be switched, because the binding is the key's rule and not a card's.

`project fit check|allow|deny|forget|preferences|decisions` reads the rows and remembers a standing
answer without a window; answering one *waiting* question (continue, switch, cancel) is the window's
call, and the command line does not have it. A bot can raise the same question itself with the `propose_project_switch` tool; the tool
validates the suggested project and category, waits for the person, and moves nothing on its own. A
`switch` answer ends the bot's turn rather than re-resolving the provider mid-call.
