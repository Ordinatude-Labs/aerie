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
| **Read-only by default**; a declared write goes through the normal policy and approval, through the **same** `Gate` | **Built** | With no `--write`, only `read_file`, `list_files`, `recall`, `read_messages`, and `schedule_list` are offered, and the executor refuses `run`, `run_host`, and any other name before the machine is asked. With `--write`, the ordinary catalogue runs unchanged — including `run` in the container and `run_host` on the machine — through `tools::Gate`, the gate a person's turn uses. An unanswered card is a refusal, and a refused call makes the run `refused`. The `a_declared_write_can_run_in_the_container_and_on_the_host_through_the_gate` test proves both commands reach the machine and that a read-only routine does neither; `a_fake_loopback_provider_records_the_run_and_shows_which_path_the_write_took` proves the declared write raises a card where the read-only run refuses before the gate. |
| Every run has an **idempotency key** and a **run record**: start, end, tokens, cost, actions, result | **Built** | `routine_runs` (migration `0119`): the key is `<routine id>:<planned time>` and is unique; start, end, state, tokens, cost, actions, and result are stored. Tokens and cost are the provider's own reported usage priced by `prices::cost_micros`. The `a_fake_loopback_provider_records_the_run_and_shows_which_path_the_write_took` test drives `routine::fire` through the real `tools::Loop` with a fake loopback provider, which needs no API key, and checks the recorded 26 tokens and 36 micro-units from its reported usage. The fake loopback provider needs no API key; an opt-in test (`a_routine_against_a_live_provider_stays_under_its_cap`, ignored unless `AERIE_LIVE_BASE_URL`, `AERIE_LIVE_MODEL`, and `AERIE_LIVE_API_KEY` are set) runs the same path against a real OpenAI-compatible provider and asserts the reported tokens and cost stay under the cap. The arithmetic (`charge`) and the record are tested separately. |
| **Missed runs are skipped, not backfilled**, unless the routine says otherwise | **Built** | The routine's schedule defaults to `missed_run = skip`, and the engine's `MISSED_GRACE_SECS` rule does the skipping. `--missed-run run_once` fires the newest window late, once. `--missed-run catch_up` fires every missed planned window in order, up to `CATCH_UP_LIMIT` (8); past that it fires the first eight, skips to the next window after now, and records how many it skipped. |
| **Pause, resume, and run-now** are available in the UI | **Built** | The panel's routines section has a switch (pause/resume) and **Run now**; both call `POST /routines`, the same store calls the command line uses. `crates/desktop/tests/routine_ui.rs` drives the generated Slint window through the headless testing backend, and the route, store calls, and profile gate are tested. `aerie-hub routine pause|resume|run-now` is the same three actions. |
| A routine that **fails twice in a row pauses itself and alerts** the human | **Built** | `routine::FAILURES_BEFORE_PAUSE = 2`. The second consecutive failure sets the schedule row to `paused` and writes `routine.paused_after_failures` plus a local `notification` audit row — the existing notification path (`notify_rules` reads the first, the window reads the second). No new channel. |
| Routine output goes to the **workspace and the inbox**; it does not notify on every run | **Built** | A `done` run writes `routines/<name>/<run id>.md` in the bot's workspace (temporary file then rename) and sends one `inform` message to `human` with the result. A failed run writes its record to the workspace only; the alert above is the only notification. A routine that names `--deliver <channel>` also sends the redacted, one-line result through that existing notification channel after the inbox message. An empty destination keeps the inbox as the only place. |

## Where the cap comes from
The cap is on **spend**, so it uses the cost accounting that already exists. Each model call is priced
with `aerie_store::prices::cost_micros` from the provider's reported input and output tokens; the meter
refuses the next call once the cap is reached and withholds a reply that would pass it. A model with
**no price** cannot be capped, so the routine **refuses the run** rather than run uncapped. The cap is
in micro-units of a dollar: `1,000,000` is `$1`.

## Commands

In the window, an empty routine list says so and points at the form directly below it: a name, the
bot it runs as, an interval, a prompt, and a per-run cap. Adding one uses the same store call as
`routine add`.

```
aerie-hub routine add digest --bot planner \
  --prompt "Summarise yesterday's commits on the release branch" \
  --scope "the release branch only" \
  --budget-micros 2000000 \
  --reasoning-effort high \
  --deliver ops-slack \
  --cron "0 9 * * 1-5" --timezone Europe/London

aerie-hub routine add publish-notes --bot planner \
  --prompt "Commit the digest to the notes branch" \
  --scope "the notes branch only" \
  --write "commit a note to the notes branch" \
  --budget-micros 2000000 \
  --every 86400 --missed-run catch_up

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

## Created by the assistant

The assistant can create a routine at a person's request with the `routine_create` tool: a name, a
prompt, a scope, its own bot, an optional declared write, a positive `budget_micros`, and cron with a
timezone or `every_secs`. The model turns "every weekday at 09:00" into `0 9 * * 1-5`; there is no
natural-language parser. An empty write means read-only, which is the default. The action the card is
bound to carries the whole routine, so an approval is for that prompt, scope, bot, write, cap, and
timing and for nothing else.

Two rules stand in front of it, and [ADR 0065](../decisions/0065-unattended-work-is-opt-in-and-never-recursive.md)
records them:

- **The bot is opted in by a person.** `aerie-hub bot cron on <bot>` writes the audited per-bot setting.
  Off is the default, grants nothing else, and makes `routine_create` refuse with one sentence naming
  the command.
- **A run cannot schedule itself.** A turn the routine runner starts has no model on its executor, and
  `routine_create` refuses when it sees that. A declared-write routine that tries to create another
  routine, pause one, or remove one is refused; it says what it wanted in its answer instead.

`cronjob_manage` lists (R1), and pauses, resumes, or removes (R2) the caller bot's own routines and
command schedules. It never touches another bot's rows. A remove is destructive, is carded, and writes
`cronjob.removed` naming what was deleted. A routine paused or resumed this way moves the same timing
row the panel and `aerie-hub routine pause|resume` move.

The command line takes `--missed-run skip|run_once|catch_up`. The window's add form carries the
same catch-up switch, and `POST /routines` with `action: "add"` takes the missed-run policy, scope,
and declared write scope. The form also takes either an interval in minutes or a cron expression
with an IANA time zone (empty means UTC), matching the command line and `routine_create`. Each row
has an **Edit** control that prefills the form from the routine's stored fields and timing; **Save
routine** sends `action: "edit"` (and the form can switch between an interval and cron), while
**Cancel** clears editing. `routines::update` writes the routine and its schedule timing in one
transaction, keeping the name, owner, state, failure count, and any command-line window.

## Reasoning effort and delivery

A routine may ask its provider for a reasoning effort with `--reasoning-effort`. The levels are
`none`, `minimal`, `low`, `medium`, `high`, `xhigh`, and `max`, and the level is clamped to what the
model supports before every call in the run's tool loop writes it. The precedence is an operator row,
then what the provider discovered, then the shipped catalog for a known family, then pass-through
for an unknown model. A level above the top clamps down, a level below the bottom uses the lowest, a
request for `none` on a mandatory model uses the lowest, and a call that offers tools clamps within
the model's tool levels. The request is written in the shape the provider row's reasoning dialect
names:

- `openai` writes the top-level `reasoning_effort` key. OpenAI, NeuralWatt, Nous Portal, Ollama,
  vLLM, and Custom start here.
- `openrouter` writes OpenRouter's `reasoning` object: `{"effort": <level>}`.
- `omitted` writes no key, for a strict OpenAI-compatible endpoint that rejects a field it does not
  know.

An empty value uses the record's default level when one exists and sends **no** key otherwise. The
window's form field and `POST /routines` carry the same value. The dialect is a provider setting, not
a routine setting: `provider add --reasoning-dialect` or the provider form writes it. The levels are
data in the provider: `provider reasoning set|list|clear` writes an operator row, a provider's model
list supplies a discovery, and `crates/hub/data/model_reasoning.json` holds the catalog.
[ADR 0066](../decisions/0066-a-provider-reads-the-reasoning-effort-in-its-own-shape.md) records the
dialect, and
[ADR 0067](../decisions/0067-a-model-s-reasoning-level-is-clamped-from-data.md) records the clamp.

A routine may name one existing notification channel with `--deliver <channel>`. A `done` run writes
the workspace record and the inbox message first, then sends the result through that channel with the
existing notification path: `local`, `desktop`, `webhook`, `slack`, `teams`, or `email`. The summary
is one line, bounded to the notification limit, and redacted with the same `Redactor` the inbox uses.
A failed run keeps its alert and posts no result. An empty destination is the inbox only.

The channel is checked when the routine is added. An unknown name, or a channel that is disabled, is
refused with a sentence that names the channel, so a run does not discover a missing destination
after it has spent the budget. The channel list is the existing `aerie-hub notify channel list`; a
routine never invents a channel kind.

## Catch-up

`--missed-run catch_up` is for a routine whose every window matters: a digest that missed a night
still wants the night's windows, not only the newest one. When the first missed window is more than
`MISSED_GRACE_SECS` (one minute) late, the tick fires each planned window in order, oldest first and
newest last, and each run keeps the key `<routine id>:<planned time>`. The timing row is advanced
before each run, so a crash or a second tick cannot repeat a window.

The limit is `CATCH_UP_LIMIT = 8`. A longer outage fires the first eight windows, moves the schedule
to the first window after now, and writes one `routine.catch_up_limited` audit row naming the number
of windows it skipped. A tick never walks an unbounded backlog: the count stops at 10,000 windows,
and the audit row carries `truncated = true` if that guard was reached.

Catch-up belongs to routines only. A **command** schedule with `--missed-run catch_up` behaves as
`run_once`: backfilling commands is a different decision, because a command may write, copy, or
delete, and the person asked for one run rather than a replay.

## What this slice does not build

- **No `run` or `run_host` in a read-only routine.** A command is read-only or not per command, and this
  build has no way to show that a particular argv writes. A routine that declares a write is offered
  both through the ordinary catalogue and gate; a read-only routine refuses them with the sentence
  that names the missing declaration.
- **A run has its own conversation.** The prompt and the answer (or the failure) are written to a
  conversation titled `Routine · <name> · run <id>`, owned by the routine's owner, and the run row
  carries its identifier. The run record is still the authority on tokens, cost, and calls; the
  conversation is the readable copy and is listed with the person's other conversations.
- **No command backfill.** `catch_up` is a routine policy; a command schedule that names it runs
  once late instead of replaying a backlog.
- Nothing else in the seven bullets is absent. The Slint binding has an automated headless test,
  and the live-provider test is opt-in because it needs credentials.
