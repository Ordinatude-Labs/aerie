# Bot squads

Status: partly built. The Phase 7 track was resumed by the owner
([ADR 0047](../decisions/0047-phase-7-is-resumed.md)) after [ADR 0028](../decisions/0028-phase-7-track-dropped.md)
dropped it; ADR 0028's four refusals still hold. The first slice — the usage profile, the bots it
names, the cap, and the feature toggles — is built (§7.49.278), and the second, the task board, is
built too (§7.49.283, [board](../operations/board.md)). The squad object a person can see, squad
membership, and the shared workspace are the next slices.

A squad is a named set of bots that share a task board and a workspace, each with one role. Squads
are optional, and the default product is still one bot with tools, one conversation, and one task at a
time.

Parent: [docs/README.md](../README.md).

## Design source

- [7.15 Role-based bot squads and shared workspace](../plan/implementation-plan.md#715-role-based-bot-squads-and-shared-workspace)
- [Usage profiles](../operations/profiles.md) — what the first slice built.

## What is decided and built

**The question.** The setup wizard asks "How do you work?" and offers **Solo** (the default),
**Small team**, **Release squad**, and **Custom**. Settings → How you work changes the answer later.

**The bots each answer names.**

| Answer | Bots | Roles |
|---|---|---|
| Solo | the installation's own assistant, as the planner | `planner` |
| Small team | Implementer, Verifier | `worker`, `reviewer` |
| Release squad | Supervisor, Planner, Implementer 1 and 2, Verifier 1 and 2, Support, Security, Integrator | `coordinator`, `planner`, two `worker`, two `reviewer`, `support`, `security`, `integrator` |
| Custom | none | — |

They are created through the same store call the window's **New bot** field uses. There is no second
way to write a bot row.

**Roles are labels.** A role never grants a capability. The gate, the risk classes, and the
container/host boundary are unchanged, and no code path reads a role when it decides what a tool may
do. A squad is more bots, not more permission.

**A profile is a template, not a lock.** Re-applying it duplicates no bot and rewrites neither a role
nor instructions a person changed. A bot the new profile does not name stays, with its history, and
the answer says so.

**The cap.** Squads are capped per user, three by default, from the `squad_cap` setting. The refusal
is a sentence naming the cap and where it is set. The cap is enforced in `aerie_store::squads::add`.

**The toggles.** Six surfaces — squads, board, routines, shared workspace, lab, integrations — are
stored per profile and shown in Settings. A toggle that is off hides a surface and deletes nothing.
The squads toggle hides the bot list beyond one planner (and the phone picker), the board toggle hides
the board section, and the routines toggle hides the schedule list; the other three hide nothing
because no such surface exists yet.

**The board.** A squad has boards and a board has tasks; a task has one owner, a state, a priority,
the evidence it produced, and a named blocker when it is stuck. The states are the board's own —
`open`, `assigned`, `active`, `blocked`, `done`, `cancelled` — and the assignment rules are code with
tests: one owner, reassignment as an event with a reason, a WIP limit per role (two by default),
assignment never starting work, no done without evidence, only the owner completing (with a reviewer
when the task asks for one), and a blocked task naming its blocker and unblock owner. A bot has four
tools — `board_list` (R0), `board_claim`, `board_update`, `board_assign` (R1) — none of which needs a
card, and the window draws the board. See [the board](../operations/board.md).

**Promote and collapse.** `profiles::promote` turns squads and the board on and renames nothing; the
planner keeps its row and its transcript. `profiles::collapse` checks the board: it refuses while any
open task is not the planner's, naming the tasks, and succeeds once they are closed or reassigned.

## What is not built

- The squad object: a squad a person can name, see, and put bots in. The `squads` table holds only an
  owner and a name, for the cap.
- Squad membership: which bots are in which squad, and a board chosen per squad in the window (the
  route takes `?squad=`, and the window draws the first squad's board).
- A promoted planner actually holding the `coordinator` role — the role arrives with the squad slice.
- The shared workspace, routines objects, lab locks, and connectors.
- An administrator hiding a profile from the wizard, and a window control for the cap.

## Open items

- Fill the squad object and the board from the design source in the slices that build them.
