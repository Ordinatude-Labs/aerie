# Routines

A **schedule** fires a command on a machine. A **routine** fires *the assistant*: it is a prompt, a
scope, a schedule, an IANA time zone, and a budget cap. The run is the same tool loop a person's
conversation uses — the same `Gate`, the same risk classes, the same container boundary — so a routine
is not a way to run something unapproved.

This page says what §7.15's "Routines and schedules" bullet list asks for, and whether each part is
built in this slice. Where something is not built, it says so plainly instead of implying it.

## The seven bullets

| §7.15 says | Built? | Where, or why not |
|---|---|---|
| A routine is a **prompt, a scope, a schedule, a time zone, and a budget cap** | **Built** | `routines` (migration `0119`) stores the prompt, scope, declared write, bot, owner, and cap. The schedule and the time zone live in the `schedules` row it owns: cron in an IANA zone is the engine's, not a copy. `aerie-hub routine add` takes all of it. |
| **Read-only by default**; a declared write goes through the normal policy and approval, through the **same** `Gate` | **Built** | With no `--write`, only `read_file`, `list_files`, `recall`, `read_messages`, and `schedule_list` are offered, and the executor refuses any other tool before the machine is asked. With `--write`, the ordinary catalogue runs through `tools::Gate`, the gate a person's turn uses. An unanswered card is a refusal, and a refused call makes the run `refused`. |
| Every run has an **idempotency key** and a **run record**: start, end, tokens, cost, actions, result | **Built**, with one honest gap | `routine_runs` (migration `0119`): the key is `<routine id>:<planned time>` and is unique; start, end, state, tokens, cost, actions, and result are stored. Tokens and cost are the provider's own reported usage priced by `prices::cost_micros`. **Gap:** the *loop's* token total is what the meter saw across its model calls; this build has no end-to-end test that drives a real provider and checks the figure, because there is no provider in the test suite. The arithmetic (`charge`) and the record are tested; the provider call is not. |
| **Missed runs are skipped, not backfilled**, unless the routine says otherwise | **Built** | The routine's schedule defaults to `missed_run = skip`, and the engine's `MISSED_GRACE_SECS` rule does the skipping. `--missed-run run_once` is the explicit "otherwise". |
| **Pause, resume, and run-now** are available in the UI | **Built on the surface that exists**, compile-checked only | The panel's routines section has a switch (pause/resume) and **Run now**; both call `POST /routines`, the same store calls the command line uses. The Slint binding has no automated test: the route, the store calls, and the profile gate are tested. `aerie-hub routine pause|resume|run-now` is the same three actions. |
| A routine that **fails twice in a row pauses itself and alerts** the human | **Built** | `routine::FAILURES_BEFORE_PAUSE = 2`. The second consecutive failure sets the schedule row to `paused` and writes `routine.paused_after_failures` plus a local `notification` audit row — the existing notification path (`notify_rules` reads the first, the window reads the second). No new channel. |
| Routine output goes to the **workspace and the inbox**; it does not notify on every run | **Built** | A `done` run writes `routines/<name>/<run id>.md` in the bot's workspace (temporary file then rename) and sends one `inform` message to `human` with the result. A failed run writes its record to the workspace only; the alert above is the only notification. |

## Where the cap comes from

The cap is on **spend**, so it uses the cost accounting that already exists. Each model call is priced
with `aerie_store::prices::cost_micros` from the provider's reported input and output tokens; the meter
refuses the next call once the cap is reached and withholds a reply that would pass it. A model with
**no price** cannot be capped, so the routine **refuses the run** rather than run uncapped. The cap is
in micro-units of a dollar: `1,000,000` is `$1`.

## Commands

```
aerie-hub routine add digest --bot planner \
  --prompt "Summarise yesterday's commits on the release branch" \
  --scope "the release branch only" \
  --budget-micros 2000000 \
  --cron "0 9 * * 1-5" --timezone Europe/London

aerie-hub routine list
aerie-hub routine pause digest
aerie-hub routine resume digest
aerie-hub routine run-now digest
aerie-hub routine runs digest --limit 10
```

`routine add` prints the name and the first due time. `routine runs` prints each run's state, start,
tokens, cost, and result; `--json` prints one object per line.

A routine's timing row is named `routine:<name>` and is **not** in `aerie-hub schedule list`: it has no
command, and offering it there would be a row that cannot run as a schedule.

## What this slice does not build

- **No edit form in the window.** A routine is created with the panel's add form or `aerie-hub
  routine add`; the panel pauses, resumes, and runs it. Changing a routine after it exists is still
  the command line's job.
- **No `run` or `run_host` in a read-only routine.** A command is read-only or not per command, and this
  build has no way to show that a particular argv writes. A routine that needs a command declares a
  write, and then goes through the gate like any other turn.
- **A run has its own conversation.** The prompt and the answer (or the failure) are written to a
  conversation titled `Routine · <name> · run <id>`, owned by the routine's owner, and the run row
  carries its identifier. The run record is still the authority on tokens, cost, and calls; the
  conversation is the readable copy and is listed with the person's other conversations.
- **No catch-up.** A window passed while the hub was down is skipped by default; `run_once` fires it
  late, once, without backfilling the windows before it.
- **No automated test for the Slint binding** (see the table above).
