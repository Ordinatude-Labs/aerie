# Schedules

A schedule fires a command on a fixed interval, on a machine, with no client
connected. The hub's serving process reads the due rows once a second, creates a
task, and dispatches it. Nothing else is needed: start the hub and a schedule
fires while everybody is asleep.

This page covers what exists. §7.27 of the implementation plan covers the rest of
what is designed and not built.

## Deferred work

Light, non-urgent work goes to the deferred queue rather than a schedule: a title, a summary, a
classification, a report draft. A deferred task never writes and never approves. It runs on a
provider that is **free, local, or under an active discount**; on a `by_time` task whose deadline has
arrived, because that is why it was queued; or on a paid route **while the hub has no provider call
in flight**. The last one is the idle trigger: the serving hub and the background runners share one
in-flight counter, so a deferred task waits while a person's call is running and takes the paid route
once that call finishes.

The queue is bounded at 200 tasks, a prompt at 16 KiB, and the automatic runner at $5 of provider
spend per hour. A task whose own cost ceiling is below the cheapest route's estimate fails with a
sentence instead of being charged.

A configured **paid-work window** is a fourth trigger: while it is open, a paid route runs even if
another provider call is in flight. The window is `HH:MM-HH:MM` in an IANA time zone, wraps midnight,
and is stored under the `deferred_window` setting. Free, local, discounted, due, and promoted work
runs outside it as before. Save or clear it with:

```bash
aerie-hub deferred window-set --window 22:00-07:00 --timezone Europe/London
aerie-hub deferred window
aerie-hub deferred window-clear
```

Settings -> Work -> Deferred queue has the same window form. `aerie-hub deferred
add|list|run|cancel|promote|remove` and that queue panel are the task surfaces; `run` claims one
task under the same rules, and `promote` marks one for a person to run themselves (or runs it from
the window, with the promotion rule skipping the cheap-route condition).

## Adding one

```
aerie-hub schedule add nightly-copy --every 3600 --machine <id> --cwd /srv -- \
  /usr/bin/rsync -a /srv/data/ /srv/backup/

aerie-hub schedule add mornings --cron "0 9 * * 1-5" --timezone Europe/Berlin \
  --machine <id> --cwd /srv -- /usr/local/bin/report
```

- `--every` is seconds, or `--cron` is a five-field expression with `--timezone`
  (an IANA name, UTC by default). Give one, not both.
- `--cwd` must be absolute. A relative directory would resolve against whatever
  directory the agent happens to run in.
- `--machine` names one machine. Without it the task goes to the first active
  machine, which is the same rule `task dispatch` uses.
- The command is the arguments after `--`.
- `--container [IMAGE]` runs each firing in a container, on the same terms as
  `aerie-hub run --container`: the agent owns the runtime and the image allowlist. See
  [containers.md](containers.md).

The command prints the name and the first due time.

## From the assistant

The assistant can create a command schedule at a person's request with the `schedule_create` tool. It
takes `every_secs`, `once` with `after_secs`, or a five-field `cron` expression with an IANA
`timezone`; an interval and a cron rule cannot be given together. The model turns "every weekday at
09:00" into `0 9 * * 1-5`; there is no natural-language parser, and the expression is checked by the
same parser `aerie-hub schedule add` uses, so a typo is refused with that parser's sentence.

The schedule belongs to the caller's bot, runs in its own workspace and image, and can never name
another machine. Two rules stand in front of it, recorded by
[ADR 0065](../decisions/0065-unattended-work-is-opt-in-and-never-recursive.md):

- **The bot is opted in.** `aerie-hub bot cron on <bot>` writes the audited per-bot setting; off is the
  default and grants nothing else. With it off, `schedule_create` refuses in one sentence naming the
  command, before any card is drawn.
- **A run cannot schedule itself.** A turn that a routine started cannot call `schedule_create` or
  `cronjob_manage`, whatever the opt-in says. A schedule created inside a scheduled run would be a
  tree nobody sees grow.

`cronjob_manage` lists (R1), and pauses, resumes, or removes (R2) the caller bot's own command
schedules and routines. The card for a remove names the row, and `cronjob.removed` records the kind,
name, and timing after it is gone.

## What a schedule can and cannot do

A schedule never approves anything. The task it creates goes through the same gate
as a task typed at the command line, so:

- An R2 or R3 action needs a per-action approval that is already valid for that
  machine and that exact command. Without one the run is **refused**, the task ends
  `failed` with the reason, an audit row `schedule.refused` is written, and the
  schedule keeps its interval.
- A held or quarantined machine, a fleet hold, or a revoked machine refuses the run
  the same way.
- One run at a time. While the task of the previous run has not ended, the next
  window is **skipped** and an audit row `schedule.skipped` says so. This is the
  default overlap policy from the plan; `queue` and `cancel_previous` are not built.

The consequence is worth stating plainly: a schedule is a way to run work nobody is
watching, and the approval gate still stops it. If you want unattended work, it has
to be an R0 or R1 action.

## Cron

The five fields are minute, hour, day of month, month, and day of week. A field
accepts `*`, a number, a range `a-b`, a step `*/n` or `a-b/n`, and a comma-separated
list. `7` and `0` are both Sunday. A day of month and a day of week that are both
restricted are combined with "or", as `cron(8)` does: `0 0 1 * 1` fires on the first
of the month and on every Monday.

The wall clock in the schedule's zone decides when a run is due, so:

- A time the clock skipped — the hour that daylight saving removes — does not fire
  that day. A run at 02:30 in a zone that jumps from 02:00 to 03:00 waits for the
  next day.
- A time the clock repeats runs once. The search starts after the previous run, so
  the second 01:30 is not a second firing.

`aerie-hub schedule next <name> --count 5` prints the next runs, formatted in the
schedule's own zone, computed the way the scheduler computes them. A command that
fires every minute is a fine way to check a new expression. An expression that can
never fire — `0 0 30 2 *` — is refused when you add it, not at the first tick.

## Windows and jitter

A window says when inside the day a run may start, and on which days:

```
aerie-hub schedule add office --cron "0 * * * *" --timezone Europe/Berlin \
  --window 09:00-17:00 --days mon-fri --jitter 60 \
  --machine <id> --cwd /srv -- /usr/local/bin/check
```

- `--window HH:MM-HH:MM` is read in the schedule's zone. `09:00-17:00` allows a run
  that starts at 09:00 through one that starts at 16:59. A window that crosses
  midnight is refused: two schedules say that more clearly than one that wraps.
- `--days` takes names, numbers, or ranges of either: `mon-fri`, `1,3,5`, `sat,sun`.
  `0` is Sunday.
- A candidate a window refuses is not a run. The scheduler searches for the next one
  the window allows, so `0 * * * *` inside `09:00-17:00` fires at 09:00, 10:00, …
  16:00 and then waits for the next morning.
- An interval keeps its rhythm through a closed window: every 30 minutes inside
  `09:00-10:00` fires at 09:00 and 09:30, and the 08:30 that the window refused does
  not shift the ones that follow.
- `--jitter <secs>` delays a run by a stable amount inside the ceiling, derived from
  the schedule and the planned time. Two schedules that both fire on the hour do not
  arrive together, and a restart does not reshuffle the delay. The ceiling is 900
  seconds. The delay is applied after the window check, so a run that the window
  allowed is not pushed out of it.

`--max-runs <n>` stops a schedule after `n` firings: it pauses itself, records
`schedule.completed` with the count, and waits for a person. A run the gate refused
does not count, because nothing fired. A one-off job is easier to watch as "every
minute, once" than as a manual stop.

A rule and a window that never agree — `30 2 * * *` inside `09:00-17:00` — is refused
when the schedule is added. `schedule next` prints what the scheduler will do, jitter
included, so the answer is the real one.

## Missed windows

A window that passes while no tick is running — the hub was stopped, or blocked for
more than a minute — is late. `--missed-run` decides what happens:

| Value | Behaviour |
| --- | --- |
| `run_once` (default) | The run happens as soon as the hub is back, and the next window counts from then. |
| `skip` | The window is dropped, `schedule.skipped` records how late it was, and the schedule waits for the next one. |
| `catch_up` | A routine fires every missed window in order, up to 8; a command schedule treats it as `run_once`. |

`skip` is what a run that must happen at a particular hour needs: a backup that
starts six hours late is not the backup you asked for. `run_once` is for "it does not
matter when, as long as it happens".

`catch_up` is a **routine** policy (see [`routines.md`](routines.md)). A command
schedule accepts the value but fires once, because replaying a command is a
different decision: it may write, copy, or delete, and the person asked for one run,
not a backlog.

The grace is one minute. A tick runs every second, so a window a minute old means the
scheduler was not running.

## Windows that are skipped for other reasons

The next due time is set from the moment the run was attempted, not from the
previous due time. A command schedule that was stopped for an hour does not fire
twelve catch-up runs when it starts: it fires once and waits for the next interval.
A routine with `--missed-run catch_up` is the exception, and the scheduler fires its
owed windows; a command backfill is not built.

## Failures and the lease

A schedule that fails three runs in a row pauses itself and records
`schedule.paused_after_failures` with the count and the task. A `done` run clears the
count, and the same failed task is counted once however many ticks see it. A schedule
that pauses itself waits for a person: `schedule resume <name>` starts it again.

The scheduler holds a lease for three seconds and renews it on every tick, so two hubs
reading one database do not both fire every schedule. The second process follows and
takes over within three seconds if the first stops. `aerie-hub serve` logs which holder
it is when it takes the lease and when it loses it.

## Commands

| Command | What it does |
| --- | --- |
| `schedule add <name> --every <secs> [--machine <id>] [--cwd <dir>] -- <argv>` | Add a schedule, due one interval from now. |
| `schedule list [--json]` | Show every schedule, its state, its next due time, and its run count. |
| `schedule pause <name>` | Stop the window from firing. |
| `schedule resume <name>` | Make it active again, due one interval from now. |
| `schedule run <name>` | Make it due at the next tick. The window after it is computed from the spec. |
| `schedule next <name> [--count <n>]` | Print the next run times in the schedule's zone. |
| `schedule remove <name>` | Delete the schedule. Tasks it already created stay. |

Every change writes an audit row: `schedule.created`, `schedule.paused`,
`schedule.resumed`, `schedule.run_now`, `schedule.removed`, and, at run time,
`schedule.fired`, `schedule.refused`, and `schedule.skipped`.

## Checking one

```
aerie-hub schedule list
aerie-hub schedule list --json | grep nightly-copy
aerie-hub task collect <last_task>
```

`collect` prints the state, the exit code, and, when the run was refused, the
reason. The `last_task` field of `schedule list --json` names the task of the most
recent attempt.

## What is not built

- Windows beyond an hour of lateness: the grace is a fixed minute, and a run that
  arrives after a long outage is treated the same as one that arrives after a short
  one.
- A catch-up policy for command schedules. `catch_up` is a routine policy; replaying
  a command is a different decision. Notification of a missed run is also not built.
- A pause after three consecutive failures.
- A scheduler lease, so two hubs on one store cannot both tick. The deployment is
  one hub per store, and the window is spent before the task is dispatched, so a
  second tick cannot see the same window.
- Event and webhook triggers.
