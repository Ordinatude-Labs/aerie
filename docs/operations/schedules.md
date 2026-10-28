# Schedules

A schedule fires a command on a fixed interval, on a machine, with no client
connected. The hub's serving process reads the due rows once a second, creates a
task, and dispatches it. Nothing else is needed: start the hub and a schedule
fires while everybody is asleep.

This page covers what exists. §7.27 of the implementation plan covers the rest of
what is designed and not built.

## Adding one

```
aerie-hub schedule add nightly-copy --every 3600 --machine <id> --cwd /srv -- \
  /usr/bin/rsync -a /srv/data/ /srv/backup/
```

- `--every` is seconds. There is no cron expression, time zone, window, jitter,
  or `max_runs` yet.
- `--cwd` must be absolute. A relative directory would resolve against whatever
  directory the agent happens to run in.
- `--machine` names one machine. Without it the task goes to the first active
  machine, which is the same rule `task dispatch` uses.
- The command is the arguments after `--`.
- `--container [IMAGE]` runs each firing in a container, on the same terms as
  `aerie-hub run --container`: the agent owns the runtime and the image allowlist. See
  [containers.md](containers.md).

The command prints the name and the first due time.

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

## Missed windows

The next due time is set from the moment the run was attempted, not from the
previous due time. A hub that was stopped for an hour does not fire twelve catch-up
runs when it starts: it fires once and waits for the next interval. A `run_once`
catch-up policy is a later change.

## Commands

| Command | What it does |
| --- | --- |
| `schedule add <name> --every <secs> [--machine <id>] [--cwd <dir>] -- <argv>` | Add a schedule, due one interval from now. |
| `schedule list [--json]` | Show every schedule, its state, its next due time, and its run count. |
| `schedule pause <name>` | Stop the window from firing. |
| `schedule resume <name>` | Make it active again, due one interval from now. |
| `schedule run <name>` | Make it due at the next tick, without changing the interval. |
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

- Cron, time zones, windows, jitter, and `max_runs`.
- A catch-up policy, and notification of a missed run.
- A pause after three consecutive failures.
- A scheduler lease, so two hubs on one store cannot both tick. The deployment is
  one hub per store, and the window is spent before the task is dispatched, so a
  second tick cannot see the same window.
- Event and webhook triggers.
