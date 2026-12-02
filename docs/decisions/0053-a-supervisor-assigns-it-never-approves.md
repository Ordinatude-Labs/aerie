# 0053: A squad supervisor assigns work, and it never approves

Status: draft (Version 2, not in release 1.0).

Parent: [docs/README.md](../README.md).

## Context

A squad has exactly one supervisor (`membership::set_supervisor` enforces it), a board with WIP
limits, roles, and a claim rule, and `board::assign_auto` can choose a reviewer or owner by
round-robin or least-loaded. What does not exist is the loop that does the choosing: a squad with
unowned work waits for a person or a bot to claim it.

The design gives the supervisor a bounded role (§7.15): it coordinates, it cannot grant more
capability than it has, it cannot approve R2/R3, and it cannot merge. Those limits are the decision,
not the loop.

## Decision

The supervisor is a deterministic dispatcher first. It is not a second model call in this version.

- **A task carries the role it needs.** Migration `0151` adds `board_tasks.required_role` (empty for
  a task that names none). The board form and `board_update` may set it when a task is created; an
  empty required role means any squad member may take it. Without this column "assign by role" has no
  data to read.
- **What it does.** Once per minute, in the serving hub, for each squad with a supervisor: read the
  board, and for each unowned task in `open` whose required role (when set) has an eligible member
  under the WIP limit, assign the least-loaded eligible member with `board::assign` and the reason
  `supervisor: <strategy>`. Nothing else. The store's `assign` is the rule; there is no separate
  auto-assign helper on the board.
- **What it never does.** It cannot approve a card or a review, change a role or binding, grant a
  privilege, change a budget, spawn or remove a bot, merge, or complete a task. Those are the person's
  actions, and the supervisor has no code path to them.
- **It cannot assign out of the squad.** The receiver is a member of the task's squad, chosen by the
  store's own rule; a task whose required role has no eligible member is left open and audited
  `supervisor.unfilled` with the role named, once per task per hour rather than every tick.
- **It is not a reviewer of its own assignment.** A supervisor that is also the only eligible member
  may assign to itself; an author cannot claim their own task, and the existing rule still refuses it.
- **Bounded.** At most `SQUAD_CAP` assignments per squad per tick, one audit row per assignment
  (`supervisor.assigned`), and one per unfilled task. A squad whose supervisor is empty runs nothing.
  The usage profile's `squads` toggle and the squad's own pause stop it, the same way the profile
  stops routines.
- **Model-driven prioritisation is later.** A model may one day choose *which* task matters; it must
  not choose *whether* a person approves, and this decision does not depend on that model existing.

## Consequences

- The board stops accumulating unowned work without a person watching it, and the choice is the same
  round-robin/least-loaded rule a person can invoke today.
- A supervisor loop that only dispatches is testable without a provider, which is why it goes first.
- The `planner.rs` machine loop is untouched: it plans a job's commands and is not a squad actor.

## Alternatives considered

- **A model-driven supervisor now.** Rejected for this version: it would need a budget, a capability
  set, a prompt, and a way to audit a choice that is currently a sort. The deterministic loop is the
  part with a correctness question.
- **Let the supervisor approve its own assignments.** Rejected: approval is the person's, and a
  supervisor that could approve its own work would collapse the separation the board exists for.

## References

- [7.15 Squads, bots, and the board](../plan/implementation-plan.md)
- [ADR 0005: federated teams](0005-federated-teams-v2.md)
- [ADR 0047: Phase 7 is resumed](0047-phase-7-is-resumed.md)
