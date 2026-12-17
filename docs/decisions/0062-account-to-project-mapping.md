# 0062 Account-to-project mapping

Status: draft.

Parent: [docs/README.md](../README.md).

## Context

A project is the name work is attributed to. It carries a repository, a daily budget, and the
categories of work it accepts. The project-fit check asks a person before a request runs in a
project the work does not fit.

One signal had no source. An assistant action can use a mail or calendar account, and the design
says the hub asks before such an action when the account is not mapped to the active project. The
schema had no mapping from an account to a project, so the signal could not be read. The plan's
project-fit section and §7.49.341 record the gap.

## Decision

- An **account** is a named mail or calendar account. It has a kind (`mail` or `calendar`) and a
  name, such as a mail address. A label tells two accounts apart.
- An **operator maps** an account to a project. The map is stored in `project_accounts`, keyed by
  project, kind, and name, with a created time and who wrote it. A project maps an account at most
  once.
- The mapping is **data, not authority**. It does not bind an API key, widen a key's model or
  machine scope, change a budget, or move a request. Any of those remains its own rule.
- A request names the account it would use in `x-aerie-account`, with `x-aerie-account-kind`
  (`mail` by default). An account the active project maps passes silently.
- An account the active project does not map **parks the existing project-fit card** with the
  signal `account`. The question names the account and the projects that map it. The person may
  continue once, switch to a project that maps it, deny, or cancel.
- The signal **never switches a project or a key silently**. A switch is the person's answer, and
  the store refuses a switch to a project that does not map the account. A bound key still cannot be
  switched.
- The mapping is not a remembered category answer. `allow` is refused for an account question; the
  operator maps the account instead.
- No secret is stored. A `secret_ref` column holds a reference to a secret another table holds, and
  this build writes it empty.

## Consequences

- The hub can ask the question the design named, and the "not built" note in the operations
  document becomes a description of the built behaviour.
- A person must map accounts before work that uses them passes without a question. The map is one
  command on the command line; the window has no control for it yet.
- The question row carries the account and its kind, so the answer can check a switch and the
  record says which account raised it.
- The mapping is project-wide, and a bot or task scope can narrow it further. Migration
  `0172_account_scopes.sql` adds `bot_accounts` and `task_accounts`: no rows means the whole project
  mapping, and rows allow only the listed `(kind, account)` pairs. A scope never widens the project
  mapping, and the question records the bot and task so a switch must still be permitted by both.

## Alternatives considered

- A per-project `mail_account_id` and `calendar_account_id` column on `projects`, as an earlier
  design sketch showed. One column each cannot say which other projects map the same account, and
  the question needs the alternatives.
- A remembered `allow` for an account, like a category. It would make the map an answer to a card
  rather than operator data, and it could not name the account in a later audit without a second
  table.
- Trusting the account header as authority. It would let a request choose its own account boundary.
  The header only names what the work would use; the map decides.

## References

- [docs/operations/projects.md](../operations/projects.md)
- [docs/plan/implementation-plan.md](../plan/implementation-plan.md), project-fit section and
  §7.49.341
- ADR [0003](0003-project-scoped-provider-keys.md), which keeps a key's project binding its own rule
