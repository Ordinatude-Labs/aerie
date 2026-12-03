# 0059: A capability grant that widens a bot is not built

Status: accepted. A deliberate absence, not an unfinished slice.

Parent: [docs/README.md](../README.md).

## Context

The Phase 7 work gave a bot limits it did not have: a budget, a project scope, a squad pool, and a
tool allowlist ([ADR 0054](0054-a-budget-narrows-and-a-pool-does-not-grant.md)). Each is a narrowing.
None of them lets a bot do something it could not already do.

The question this record answers is the next request an operator will make: "give this bot
permission to run that tool", "let the integrator write to this connector without asking", "give the
supervisor a capability grant so it can do more". It is a natural request, and the implementation plan
names it each time: *a per-bot capability grant remains by decision.*

The product already has one permission answer: the gate. A tool call is classified R0 to R3, and an
R1/R2/R3 action is a card a person approves ([ADR 0044](0044-the-assistant-acts-through-gated-tools.md)).
A privilege can be granted once, for a session, or always — through that gate, bound to the action's
hash. Roles never grant anything (ADR 0028, kept by ADR 0047), and a supervisor never approves
(ADR 0053).

## Decision

**No per-bot capability grant is built.** There is no table, route, command, or tool that widens a
bot's authority beyond what the gate would allow. A bot cannot be given standing permission to run a
tool the gate would card, to reach a connector it has no assignment for, or to act outside its
squad's board and workspace.

**Narrowing is data; widening is a new permission model.** Budgets, scopes, and the tool allowlist are
rows that restrict an existing offer. A widening grant would have to say which risk classes it
covers, whether it expires, who may revoke it, what a compromised bot does with it, and how it is
audited — and it would still be a second answer to "may this call run". The gate owns that answer.

**The existing exceptions are not precedents.** A connector assignment (`may_read` / `may_write`) is
an authority over one connector, and it still passes the gate's card for a write; the `integrator`
role is a label, not a grant. A per-action privilege from ADR 0044 is a person's decision on one
action, bound to its hash, and it is not a standing capability attached to a bot. None of these is a
general widening grant, and none may be reused as one.

**Reopening this needs a threat-model change, not a feature request.** A future design would have to
show that a standing grant can be bounded, revoked, audited, and cannot be reached by a compromised
bot without the same card a person sees. Until then, the answer to "give this bot more" is a budget,
a scope, a narrower tool list, a connector assignment, or a person's approval — in that order.

## Consequences

- The gate stays the one place that decides whether a call may run, so a reviewer has one answer to
  check and one audit trail to read.
- A widened bot is not a quieter way to skip a card. An operator who wants less friction raises a
  budget or narrows a scope; an operator who wants a new action approves it through the gate.
- A compromised bot cannot inherit standing authority it was given months ago and nobody remembers.
- Some workflows stay slower than a per-bot grant would make them. That is the cost of not having a
  second permission model, and it is the cost this record chooses.
- The absence is named in the plan and in the operations guide, so it does not read as a missing
  feature somebody forgot to build.

## Alternatives considered

- **A per-bot grant table, with risk classes and expiry.** Rejected for this build: it is a second
  gate. It would need its own card, its own audit, and a rule for precedence when it disagrees with
  the gate — and the gate would still have to be asked.
- **Let a role carry a capability.** Rejected by ADR 0028 and ADR 0047: a role is a label for
  coordination, and no code path may read it when deciding what a tool may do.
- **Let the supervisor grant capabilities to its squad.** Rejected by ADR 0053: the supervisor has no
  path to a grant, and a supervisor that could widen its members would collapse the separation the
  board exists for.
- **Treat the tool allowlist as a grant when it is non-empty.** Rejected: the allowlist is a subset of
  what the bot was already offered, enforced before the gate. It cannot add an offer.

## References

- [§7.49.330 A bot has a budget and a project scope](../plan/implementation-plan.md#749330-a-bot-has-a-budget-and-a-project-scope)
- [§7.49.336 The supervisor holds the pool, and a bot may be narrowed to a tool set](../plan/implementation-plan.md#749336-the-supervisor-holds-the-pool-and-a-bot-may-be-narrowed-to-a-tool-set)
- [security/capabilities.md](../security/capabilities.md), [security/approvals.md](../security/approvals.md)
- [ADR 0044: the assistant acts through gated tools](0044-the-assistant-acts-through-gated-tools.md)
- [ADR 0047: Phase 7 is resumed](0047-phase-7-is-resumed.md)
- [ADR 0052: a plugin tool is a tool, and every call is carded](0052-a-plugin-tool-is-a-tool-and-every-call-is-carded.md)
- [ADR 0053: a supervisor assigns work, and it never approves](0053-a-supervisor-assigns-it-never-approves.md)
- [ADR 0054: a budget narrows, a squad pool does not grant](0054-a-budget-narrows-and-a-pool-does-not-grant.md)
