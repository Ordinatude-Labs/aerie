# 0054: A budget narrows, a squad pool does not grant, and a tool allowlist can only narrow

Status: accepted. Built in §7.49.330 and §7.49.336.

Parent: [docs/README.md](../README.md).

## Context

§7.15 gives each bot its own budget and project scope, and a squad a supervisor that holds a pool.
Those sentences sit beside a product rule that is older and stronger: a role never grants a
capability, and the gate is the one permission answer (ADR 0028, kept by ADR 0047; ADR 0044).

The build had neither limit. A bot could spend without a cap, work in every project, and ask for any
tool the catalogue offered. Adding limits raises the question this record answers: is a budget, a
pool, a project scope, or a tool list a **permission**, or a **narrowing**? The distinction matters
because a permission would be a second place that decides what a bot may do, and the second place is
the one a caller forgets.

## Decision

All four are owner-written limits. None grants anything.

**A per-bot budget is a cap on spend.** `bot_limits` holds a daily token cap and a monthly cost cap,
read from the same `usage_events` ledger every model call already writes. Zero means no cap; turning
both caps off deletes the row, so "no limit" has one spelling. The turn that crosses a cap is the
last one, and the next turn is refused before the provider is asked, with the cap and the spend in
the sentence. A budget says how much a bot may spend, never what it may do.

**The squad pool is the supervisor's budget, not its authority.** `squad_budgets` holds the daily
token and monthly cost pool the supervisor allocates from. `bot_limits::check` reads the bot's own
caps and then sums `usage_events` across every bot in the squad against the pool, so per-bot
allocations cannot add up past it. A bot in no squad has no pool. The pool cannot approve, grant a
privilege, change a role, spawn a bot, merge, or complete a task; those remain outside the
supervisor's code path (ADR 0053). It bounds what the squad may spend, and nothing else.

**A project scope narrows where a turn may be attributed.** `bot_projects` lists the projects a bot's
turns may name. No rows means every project; a non-empty scope allows only the listed projects and
refuses a turn that names no project, because a narrowed bot with nowhere to attribute its work has
not named one of its own. The check runs before the first provider ask.

**A tool allowlist narrows what a bot may ask for.** `bot_tools` is a list of tool names. No rows
means every tool the bot already had; rows restrict it to those names. `tools::Loop` checks
`permits_tool` before the executor and before the gate, so a refused tool never runs and the model is
told it is outside the allowlist. The allowlist cannot add a tool the catalogue does not offer, and
it cannot make the gate allow a call the gate would refuse.

**A role still grants nothing.** Nothing in these tables takes a role as input when it decides what a
tool may do or what a turn may spend. `bot budget`, `bot scope`, `bot squad-budget`, and `bot tools`
are the audited surfaces; the writes are audited as `bot.budget_changed`, `bot.scope_changed`,
`squad.budget_changed`, and `bot.tools_changed`.

**Widening a bot's capability is not one of these operations.** A per-bot grant that gives a bot
authority beyond the gate is deliberately absent; [ADR 0059](0059-a-capability-grant-that-widens-is-not-built.md)
records why.

## Consequences

- An owner can spend less and narrow work without touching the persona or the gate. Raising a budget
  or clearing a scope changes what is allowed, never what is permitted.
- A squad's spend is bounded even when nobody set a per-bot cap, which is the case the pool exists
  for: the supervisor has a number to allocate from.
- A refused turn names the cap, the spend, the project, or the tool, so the answer to "why" is a
  sentence and not a mystery.
- The allowlist is checked before the gate, so the card a person sees can never be for a tool the bot
  was not allowed to ask for.
- Two limits can stop one turn. The bot's own budget and the squad's pool are both read; the pool
  does not replace a per-bot allocation, it sits above it.

## Alternatives considered

- **Treat the squad pool as a capability grant.** Rejected: a budget is a number, not an authority.
  A supervisor with a large pool must still be unable to approve or merge, and the code holds that
  line.
- **Let a tool allowlist add tools the gate would refuse.** Rejected: that would make the allowlist a
  second permission answer. A list that could widen would need its own risk classes, its own cards,
  and its own audit; the gate already has them.
- **Make an empty scope mean "no project" rather than "every project".** Rejected: absence is the
  unbounded case everywhere else in the store, and turning the last row off must restore the default
  without a second flag.
- **Enforce the allowlist inside the gate.** Rejected: the gate answers whether an action is allowed,
  and a narrowing list is not an approval question. Checking first keeps the card truthful and keeps
  the gate's one job.

## References

- [7.15 Squads, bots, and the board](../plan/implementation-plan.md)
- [§7.49.330 A bot has a budget and a project scope](../plan/implementation-plan.md#749330-a-bot-has-a-budget-and-a-project-scope)
- [§7.49.336 The supervisor holds the pool, and a bot may be narrowed to a tool set](../plan/implementation-plan.md#749336-the-supervisor-holds-the-pool-and-a-bot-may-be-narrowed-to-a-tool-set)
- `crates/store/src/bot_limits.rs`, `crates/store/migrations/0158_bot_limits.sql`,
  `crates/store/migrations/0159_squad_budget_bot_tools.sql`
- `crates/hub/src/tools.rs` (`run_with`, the budget and scope check, the allowlist refusal)
- [operations/desktop-app.md](../operations/desktop-app.md) (the bot budget, scope, pool, and tools)
- [ADR 0044: the assistant acts through gated tools](0044-the-assistant-acts-through-gated-tools.md)
- [ADR 0047: Phase 7 is resumed](0047-phase-7-is-resumed.md)
- [ADR 0053: a supervisor assigns work, and it never approves](0053-a-supervisor-assigns-it-never-approves.md)
- [ADR 0059: a capability grant that widens is not built](0059-a-capability-grant-that-widens-is-not-built.md)
