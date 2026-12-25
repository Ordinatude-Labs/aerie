# The task board

Status: built (§7.49.283). A squad's board is the second slice of the resumed Phase 7 track
([ADR 0047](../decisions/0047-phase-7-is-resumed.md), issue
[#64](https://github.com/Ordinatude-Labs/aerie/issues/64)). The squad object a person can see, squad
membership, the shared workspace, routines objects, lab locks, and connectors are later slices.

A board is a list of tasks one squad works from. A bot claims a task, works it, and leaves evidence; a
coordinator assigns and reassigns with a reason; a reviewer confirms work that asks for one. The rules
are the reason the board exists, and each one is code in `crates/store/src/board.rs` with a test.

Parent: [docs/README.md](../README.md).

## The data

Migration `0118` adds three tables.

| Table | What it holds |
|---|---|
| `boards` | one row per board: a squad, a name, a creation time |
| `board_tasks` | one row per task: title, description, one owner, state, priority, evidence, blocker, unblock owner, whether it needs verification, and the reviewer who confirmed it |
| `board_reassignments` | append-only: task, from, to, who moved it, why, when |

**The task table is not `tasks`.** `tasks` (migration `0014`) is a unit of work handed to a machine,
with a payload and a claim; this is a task a squad talks about. The `board_` prefix keeps the two
apart in every query a reader sees.

**States.** `open` (nobody has it), `assigned` (one owner, work not started), `active` (the owner
reported work started), `blocked`, `done`, `cancelled`. The list lives in `board::STATES`; state and
priority are validated in code because SQLite cannot widen a `CHECK`.

**Owners are identifiers.** `board_tasks.owner` holds a bot's id, not its name, so renaming a bot does
not orphan its tasks. The window and the routes resolve the name.

## The rules

| Rule | Where | What a refusal says |
|---|---|---|
| One owner per task | `claim`, `assign` | `… is already owned by <bot>; a task has one owner, and a change of owner is a reassignment with a reason` |
| A reassignment is an event with a reason | `assign`, `board_reassignments` | `a reassignment needs a reason; a task does not change hands without one` |
| The history cannot be rewritten | `board_reassignments_no_update` / `_no_delete` triggers | the database refuses the write |
| A WIP limit per role, default two | `limit_for`, `check_wip` | `<bot> already has N active tasks, which is the WIP limit of M for its role; …` |
| Assignment never starts work | `claim`, `assign`, `start` | a claim leaves the task `assigned`; only `start` makes it `active` |
| No `done` without evidence | `complete` | `<task> cannot be done without evidence; leave a test result, a command log, a screenshot, or a review record first` |
| Only the owner completes | `complete` | `<bot> cannot mark <task> done: only its owner (<owner>) can, and a supervisor or coordinator is not the owner` |
| A task that needs verification needs a reviewer | `verify`, `complete` | `<task> needs a reviewer's confirmation before it can be done, and none has confirmed it` |
| A blocked task names its blocker and unblock owner | `block` | `a blocked task names its blocker …` / `… names the bot that will unblock it` |

**What the limit counts, and what it does not.** It counts tasks in `active` — §7.15's words are "two
active tasks per bot" — so a bot may hold several assigned tasks without meeting it. That is deliberate:
an assignment is somebody else's decision, and a bot that could not be handed work because it was idle
would be a board that stalls. If a squad wants assigned work counted too, that is a different limit and
it is not built.

**Changing the WIP limit.** The default is the `wip_limit` setting. A role can have its own in
`wip_limit.<role>` — `wip_limit.reviewer`, for example. A value that is not a positive number is
ignored in favour of the default: a limit nobody can parse must not become "no limit".

**A role is never a permission.** `limit_for` reads a bot's role to pick a number from the settings
table. Nothing reads a role to decide whether a caller may claim, assign, start, or complete: that is
decided by the owner column. The gate, the risk classes, and the container/host boundary are
unchanged (ADR 0028's sentence, kept by ADR 0047).

## The tools

| Tool | Class | What it does |
|---|---|---|
| `board_list` | R0 | reads the board: state, priority, title, owner, evidence |
| `board_claim` | R1 | claims an unowned task; leaves it `assigned` |
| `board_update` | R1 | `start`, `evidence`, `block`, `verify`, or `complete` |
| `board_assign` | R1 | moves a task to another bot, with a reason |

All four are in `aerie_policy::tools::risk_of` with a sentence, and none needs the gate: the board is
Aerie's own state, inside the box. A `board_*` call touches no machine, reaches no host, and starts
nothing that runs while nobody watches.

## The routes and the window

- `GET /board[?squad=<id>]` answers the selected squad's tasks, oldest first, with each owner's name
  and the evidence. No squad named means the installation's first squad.
- `POST /board` takes `{"action": …}`: `add`, `claim`, `assign`, `start`, `evidence`, `block`,
  `verify`, or `complete`. Every write that acts for a bot names it (`bot`, or `by` and `to` for an
  assignment), because the route has no session.

Both are window-only (loopback plus the per-launch secret, ADR 0069), on the same prefix and in the same shape as `GET`/`POST /profile`.

**The profile's `board` toggle bounds the surface.** With it off, a read answers no tasks and the
sentence *"The usage profile hides the board; Settings → How you work turns it back on. Nothing was
deleted."*; a write is refused in the same words. The rows stay, because a toggle hides and deletes
nothing.

The window draws a **BOARD** section in the right column from `paint_board`: tasks ordered by the
board's own states, each with its state, title, owner, and evidence. When the board is empty it draws
one next action — a title field and **Add task** — which posts the same `add` action as the command
line. The Slint binding has no automated test and none is claimed; the client, the empty-state add,
and the route are proved by `crates/desktop/tests/board.rs`.

## The first run to board path, end to end

`crates/desktop/tests/first_run_to_board.rs` is the acceptance test for the core product path. It
starts the embedded hub, completes a first run on **Small team**, then applies **Release squad** —
the profile that names a coordinator — and asserts the coordinator is the squad's supervisor. It
adds an unowned task through `POST /board`, runs the supervisor's sweep, and reads the assignment
back. It then proves the two gates: a bot whose tool allowlist excludes `read_file` is refused
before the executor runs, and a bot over its daily token budget is refused before the fake loopback
provider is asked. Finally a person relays one message through `POST /messages` and reads it back
with `origin` stamped `human` by the hub.

Run it with:

```sh
cargo test -p aerie-desktop --test first_run_to_board
```

The provider is a fake on loopback and the test needs no network, key, or machine.

## Collapsing a squad

§7.15 allows a collapse back to one bot only after the squad's open tasks are reassigned.
`profiles::collapse(pool, squad, planner)` refuses while any task on the squad's boards is neither
`done` nor `cancelled` and is not owned by the planner, naming the tasks; once they are closed or
reassigned it succeeds, turns the squads surface off, and deletes nothing.
