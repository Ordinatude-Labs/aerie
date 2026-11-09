# Usage profiles

A usage profile is the answer to one question the setup wizard asks: **"How do you work?"** The
answer sets the starting configuration — which bots exist, and which surfaces the window draws — and
it is a **template, not a lock**. Changing it later copies a new starting configuration; it never
deletes a bot, a conversation, or a run.

This page covers what is built. §7.15 of the implementation plan covers the rest of the design, and
[the Phase 7 status table](../plan/phases.md#phase-7-status) says what is still missing.

## Where the question is asked

- **The first run.** The wizard's third step offers the four answers and defaults to **Solo**. The
  answer travels with the owner and the provider, and the hub applies it before the window opens.
  Skipping the step records Solo rather than leaving a blank.
- **Settings → How you work.** The same four answers as buttons, and the six surfaces as switches.
  Changing a switch is the Custom answer.

## The four answers

| Answer | Bots it names | Squads | Board | Routines | Shared workspace | Lab | Integrations |
|---|---|---|---|---|---|---|---|
| Solo (default) | The installation's own assistant, as the planner | off | off | off | off | off | off |
| Small team | Implementer and Verifier | on | on | off | off | off | off |
| Release squad | Supervisor, Planner, Implementer 1 and 2, Verifier 1 and 2, Support, Security, Integrator | on | on | on | on | on | on |
| Custom | None; it keeps what was chosen | as chosen | as chosen | as chosen | as chosen | as chosen | as chosen |

The bots a profile creates carry the role §7.15 gives them — `planner`, `worker`, `reviewer`,
`coordinator`, `support`, `security`, `integrator` — and instructions in the plan's words. They are
created through `aerie_store::bots::add`, the same call the window's **New bot** field uses. There is
no second way to write a bot row.

## What a toggle does today

A toggle that is off hides a surface. It deletes nothing: the rows behind the surface stay, and
turning the toggle back on draws them again.

| Toggle | Governs today | Will govern |
|---|---|---|
| Squads | The bots column, and the phone layout's bot picker. Off draws the selected planner alone and hides **New bot**. | The squad list, squad roles, and squad membership. |
| Routines | The schedule list in the right column (`GET /schedules` and the on/off switch). Off hides the list; the schedules keep their rows and keep firing. | The routine object, its budget cap, and its per-run record. |
| Board | Nothing. No task board exists. | The task board, task ownership, and reassignment. |
| Shared workspace | Nothing. No shared workspace exists. | The versioned workspace, its diff view, and its history. |
| Lab | Nothing. No lab inventory or lock surface exists. | Lab topology, exclusive resource locks, snapshots. |
| Integrations | Nothing. No connector surface exists. | Connectors, the integrator's outbound queue, and approvals. |

This build draws only the first two, because hiding a page nobody built would claim a page exists.
The other four toggles are stored and shown so the slice that builds the surface reads the answer the
person already gave.

## A profile is a template

- **Nothing is deleted.** Applying a profile that does not name a bot leaves that bot, its role, its
  instructions, and its conversation where they are. The answer says so: "… 8 were not named by this
  profile and were left in place, with their history."
- **Re-applying is idempotent on name.** A bot that already exists is reported as present, not
  duplicated, and its role and instructions are **not** rewritten — those are a person's to change.
- **Solo creates no second bot.** Its planner is the installation's own assistant, the bot the
  window's left column already opens with.

## Roles are labels

A role names what a bot is for. It grants nothing. The gate, the risk classes, and the container are
unchanged by this slice, and no code path reads a role when it decides what a tool may do. A squad is
more bots, not more permission (ADR 0028, kept by ADR 0047).

## The cap on squads

Squads are capped **per user**, three by default. The cap is enforced where a squad is created
(`aerie_store::squads::add`), in one statement that counts and inserts, so two writes racing cannot
both become the fourth. The refusal is a sentence:

> you already have 3 squads, which is the cap; an administrator sets it in the `squad_cap` setting in
> the hub's settings table

An administrator raises it by writing `squad_cap` in the `settings` table. There is no window control
for the cap yet. Squads themselves are the next slice; the table and the cap exist now because a cap
enforced anywhere else would be a cap a second caller could skip.

## Promote and collapse

§7.15 gives two rules about changing a profile's shape:

- **Promote.** A solo conversation can be promoted to a squad; the planner becomes the supervisor and
  keeps the transcript. In this build `aerie_store::profiles::promote` turns squads and the board on,
  marks the answer **Custom** because a person changed it, and creates or renames nothing. The
  supervisor role arrives with the squad slice.
- **Collapse.** A squad collapses back to one bot only after its open tasks are reassigned.
  `profiles::collapse` checks the squad's board and **refuses** while any task that is neither `done`
  nor `cancelled` is not owned by the planner, naming the tasks and changing nothing. Once they are
  closed or reassigned it succeeds, turns the squads surface off, and deletes nothing
  ([the board](board.md)).

## Where it lives

| Piece | Where |
|---|---|
| The row and the toggles | `usage_profile` (migration `0117`), one row, a column per toggle |
| The profile and the bots | `crates/store/src/profiles.rs` |
| The cap | `crates/store/src/squads.rs`, the `squad_cap` setting |
| The bot's role | `bots.role` (migration `0117`), read and written by `crates/store/src/bots.rs` |
| The route | `GET`/`POST /profile`, loopback only, `crates/hub/src/profile.rs` |
| The window | Settings → How you work, and the wizard's third step |

`GET /profile` answers the stored answer, the four answers, the bots with their roles, and the cap.
`POST /profile` takes `{"profile": "small_team"}` or, for Custom, `{"profile": "custom", "routines":
true, …}`. A named profile's toggles come from its template; a Custom request changes only the toggles
it sends, so a client that knows five surfaces cannot turn the sixth off by omission.

## What is not built

- Squads as objects a person can see: no squad page, no membership, no assignment.
- The task board, routines objects, the shared workspace, lab locks, and connectors.
- An administrator hiding a profile from the wizard (§7.15's last rule). All four answers are offered.
- A window control for the squad cap and for promote/collapse.

Nothing here needs the internet. A profile is rows in the hub's own store, and applying one makes no
network request.
