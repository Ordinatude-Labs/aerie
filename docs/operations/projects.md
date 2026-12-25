# Projects

Status: repositories, daily budgets, attribution, and the parked fit, budget, and account questions
are built. The team features in §7.45 — shared projects, membership, review workflows — are
Version 2 and are not built.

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

- The check runs before the model is reached, so a request that is refused never spends anything.
- The call that crosses a cap is allowed and the next one is not. The count is on the spend so
  far, which is the only honest answer: the cost of the next call is not known until it is made.
- A project that has spent its cap does not fail with a bare `402`: the request parks the same
  project-fit question a category misfit raises, marked with the **`budget`** signal. Its
  alternatives are the other projects that still have room for the day. A person may continue once
  (the call that crosses the cap), switch to a project with room, or cancel. A key bound to a
  project cannot switch, because the binding is the key's rule and not a card's. A `402` still
  answers a switch whose target has no room.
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

A project that has no room in its daily budget raises the same parking question with the **`budget`**
signal, and the alternatives are the projects that still have room rather than the projects that
declare the category. `project fit decisions` prints the signal beside the verdict.

## Map an account to a project

A mail or calendar account can belong to one project. An operator maps it:

```bash
aerie-hub --data-dir /var/lib/aerie project account add \
  --project acme --kind mail --name work@example.test --label "Work mail"
aerie-hub --data-dir /var/lib/aerie project account list --project acme
aerie-hub --data-dir /var/lib/aerie project account remove \
  --project acme --kind mail --name work@example.test
```

The kind is `mail` or `calendar`, and the name is one word because a header carries it. A project
maps the same name once per kind. The row holds the project, the kind, the name, a label, who wrote
it, and a created time. It holds no secret: `--secret-ref` is a reference to a secret another table
holds, and it is empty unless a later build needs one. Every add and remove writes an audit row.

The mapping is **data, not authority**. It does not bind an API key, widen a key's model or machine
scope, change a budget, or move a request. ADR
[0062](../decisions/0062-account-to-project-mapping.md) records the decision.

### Narrow a bot or task to accounts

A bot or task can be narrowed further to named accounts the project already maps:

```bash
aerie-hub bot account-scope Builder --account mail:work@example.test
aerie-hub task account-scope task-1 --account mail:work@example.test
```

An empty `--account` list clears the scope, which restores the project-wide mapping. A scope can
only narrow the project mapping: setting an account no project maps is refused, and a scope row
never admits an account the active project does not map. The chat route reads the bot from
`x-aerie-bot` and the task from `x-aerie-task` (both window-only headers, honoured only with the
per-launch window secret, ADR 0069); a mapped account outside either
scope raises the same parking question, with the scope named in the reason. The question records the
bot and task, so a switch must land on a project that both maps and permits the account. Every change
is audited as `bot.account_scope_changed` or `task.account_scope_changed`.

## The account a request names

A request that would use an account names it in `x-aerie-account`, and names the kind in
`x-aerie-account-kind`. The kind defaults to `mail`. The header is the caller's claim about the
account the work would use; the map decides whether that account belongs in the active project.

- An account the project maps passes silently.
- An account the project does not map raises the same **parking question** with the **`account`**
  signal. The question names the account and the projects that map it.
- The answers are continue once, switch to a project that maps the account, deny, and cancel.
  "Allow here" is not offered: an operator maps the account, and a card does not.
- A switch is the person's answer. The store refuses a switch to a project that does not map the
  account, and a bound key still cannot be switched.
- A request with no `x-aerie-account` header changes nothing.

The decision row carries the signal and the account, and `project fit decisions` prints the signal
beside the verdict.
