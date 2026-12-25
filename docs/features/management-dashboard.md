# Management dashboard and cost telemetry

Status: partly built. Overview, Costs, Team, Runs, the range control, and the manager switches are in the
window. The Team tab reads the store's real teams, members, role bindings, invitations, and the range's
aggregate spend, and it shows per-person spend only where the viewer passes the hub's role/binding gate.
CSV export is not yet built.

The hub view answers "what is happening now?" The management dashboard answers "what did it cost, who
is doing what, and is the work healthy?" It is a read-only surface for the owner, and later for a
team administrator. It is not a second console for starting or approving work.

The same ledger feeds the dashboard, the 2D/3D hub overlays, the run trace, and the broadcast. A
number that appears in two places is one query, not two calculations.

The visual concept is [manage-dashboard.html](../architecture/assets/manage-dashboard.html), with a
[still](../architecture/assets/manage-dashboard.png) and the native build
[here](../architecture/assets/manage-native.png).

## What a manager needs to see

**Right now**

- Active bots, their current task, model, status, elapsed time, and context use.
- Running tasks, queued work, blocked tasks, and approvals waiting on a person.
- Spend so far this hour, token input/output, calls, and the hourly budget.
- Failures and refusals in the last hour.

**Over time**

- Cost per hour, day, week; by bot, model, provider, user, and project.
- Tokens, calls, success rate, and average cost per completed task.
- Budget burn against a daily or hourly cap, with a forecast.
- A short, cached summary of what each agent completed and what is blocked.

**Who**

- Team members and their roles, when teams exist (Version 2).
- Which agents each person owns or may use; which agents are shared.
- Per-person spend, but only for a role that is allowed to see it.
- No prompts, no model output, and no secret values.

## The usage ledger

The tree already has several partial meters:

| Existing | What it answers | Gap |
|---|---|---|
| `project_usage` | calls and tokens per project per day | no cost, no hour, no agent |
| `cross_user_calls` | one person's grant spend per call | only cross-user calls |
| `provider_key_usage` | a provider key's tokens and cost per day/model | key, not bot/task |
| `routines` / `routine_runs` | a routine's last tokens and cost | only routines |
| `subtasks` | a delegated text task's tokens and cost | only subtasks |
| `runs` | a run's bundle and identity | not the token/cost ledger |

Add one ledger, **`usage_events`**, written by the same path that already knows the provider's
reported usage:

```text
id             text primary key
run_id         text            -- the run the call belongs to
task_id        text            -- a board task, a routine, or empty
conversation_id text
bot_id         text
user_id        text
project_id     text
provider_id    text
provider       text
model          text
kind           text            -- chat | tool | subtask | routine | embedding
input_tokens   integer
output_tokens  integer
cost_micros    integer         -- 0 when unpriced
estimated      boolean         -- true for a pre-call estimate
started_at     integer         -- Unix seconds
finished_at    integer
status         text            -- running | done | failed | refused
```

Rules:

- One row per model call, written when the call finishes; a running row may be created at start with
  `status = running` and the estimate, then updated with the provider's reported numbers. A failed
  call keeps the row and its status.
- `cost_micros` comes from `aerie_store::prices::cost_micros`, the same function the router uses.
  An unpriced model leaves cost zero and `estimated` true; the UI must say "unpriced", never "$0.00".
- A tool call is not a model call. Its cost is the model call that asked for it; the tool row is
  audit, not spend. `kind = tool` exists only for a tool that itself spends a model call.
- The hourly tally is a `GROUP BY` over `started_at`; no second hourly table and no counter that can
  drift.
- Retention follows the project's existing policy; a month of rows is the default, not forever.
- A backfill from `project_usage` cannot reconstruct cost or agent, so the first slice starts at the
  migration date and says so.

## Per-task numbers in the 2D and 3D hub

Every node carries a compact **cost badge**, and the selected node opens the full numbers:

```text
ctx 14.2k · $0.03 · 42s
```

- **Context** is the input tokens the run is using. Before a reply, it is the context estimate from
  `aerie_store::context`; after, it is the provider's reported input. The badge says `est` while the
  run is in flight.
- **Cost** is the reported cost, or `unpriced`. It is never invented from a model name.
- **Elapsed** is the window's own clock, not the provider's.
- The node's ring is context against the model's window when a window is known; at 90 % it turns
  warning, not red until it actually refuses.
- In 3D the badge is a billboard that dims with depth; it is hidden below a legibility threshold and
  the inspector remains the full view.
- The terminal header repeats the same three numbers. The terminal body stays commands/results.

A **top strip** in both modes carries the hourly tally:

```text
HOUR  18 calls · 142k in / 61k out · $0.42 · 3 running · 1 approval
```

The strip is the same query as the dashboard's KPI card. It is optional in the hub view (a “cost
overlay” switch) so a person can look at the map without numbers.

## The dashboard

A new **Manage** surface beside the Hub, Settings, and conversation.

| Section | What it shows |
|---|---|
| **Overview** | Spend today/hour, active agents, running/queued tasks, approvals, failures, hourly chart, recent runs, needs-attention cards |
| **Team** | Team cards with members and status, roles and scoped bindings, invitations, and the range's spend; per-person spend only when the viewer is the installation owner, a bound `team_owner`, or has a role carrying `usage.read` bound on that team; otherwise the card says aggregate only. The installation card keeps the owner and its agents. |
| **Agents** | One row per bot: role, model, state, current task, context ring, tokens, cost, last tool, Open conversation |
| **Costs** | Stacked hourly spend by agent/model/provider; daily budget bars; token in/out; unpriced calls; CSV export |
| **Runs** | One row per run: task, agent, model, started, duration, tokens, cost, outcome; open trace/replay |
| **Alerts** | Budget threshold, cost anomaly, blocked task, failed run, approval waiting, storage/context pressure |

Filters: **Last hour / Today / 7 days / Custom**. The range is a query parameter, not a new state
machine. The default is Last hour, because that is what a manager watching work wants.

**Charts** are a small set, not a BI suite: one stacked bar for hourly spend, one line for tokens,
one ring for budget, one table per entity. Every chart has a text value and a table alternative.

## Live updates

The dashboard subscribes to the same hub event stream as the hub view. It re-queries aggregates on
`run.finished`, `tool.finished`, and `approval.resolved`, with a 5-second poll as the fallback. It
does not stream token deltas into a chart; a chart at one update per event is enough.

A summary is generated by a **cheap delegated subtask** (`subtasks` already exists), cached per run
and per hour, and labelled as a summary. Its cost is in the ledger like every other call. A summary
never reads a secret and never quotes a prompt longer than the configured limit.

## Manager control

The dashboard and the broadcast are **features a manager enables**, not surfaces that exist for
everyone by default.

| Setting | Default | Who may change it | What it governs |
|---|---|---|---|
| **Manager dashboard** | Off on a fresh installation | Owner, or a team administrator in v2 | Manage is hidden, `/window/overview` and `/window/usage` return not-found, and the hub cost overlay is hidden |
| **Live broadcast** | Off | The same manager | No `aerie-broadcast` process, no HLS playlist, no HDHomeRun tuner endpoint, and the broadcast token is revoked |
| **Broadcast scope** | LAN / tailnet only | Manager | Shown in Settings → Management as LAN / tailnet or Public, loaded from the stored management row, and sent with `broadcast-on` (including when changed while already on). Public exposure is a separate explicit choice, never a default. |
| **Retention** | The installation's usage retention | Manager | How long the ledger and summaries are kept |

Rules:

- **Off means off.** The disabled surface makes no encoder process, opens no stream listener, and
  returns the same not-found answer as a surface that was never built. Disabling broadcast revokes
  every broadcast token; a TV that is already playing is cut off.
- **Enabling is an audited write.** It records who enabled it, when, the scope, and the token id.
  It does not start ffmpeg just because the toggle is on: the encoder starts on the first viewer and
  stops when the last one leaves.
- **The manager is the owner in v1.** Team roles arrive with v2. A member can never enable the
  dashboard for the team, and cannot read another member's individual spend unless a role grants it.
- **The cost overlay follows the dashboard.** If management is off, the hub map still works and
  still shows context and elapsed time, but it does not show cost or hourly spend. Context is
  operational; cost is management telemetry.
- **A manager can disable without deleting.** Off hides and refuses; it does not drop the ledger,
  the runs, or the audit chain. Re-enabling shows the same history.
- **The broadcast is independent of the dashboard.** A manager may enable the TV stream and keep
  the dashboard off, or the reverse. Both read the same ledger.
- **No self-service.** A bot cannot turn either on through a tool. There is no `enable_dashboard`
  tool, deliberately.

The first-run wizard does not ask about either feature. A fresh installation is private until its
owner opens Settings → Management.

## Data access

- `GET /window/overview?range=1h|24h|7d` — KPIs, hour buckets, top agents, attention items, and the
  `queue_depth`/`approvals_pending` counts the attention area reads.
- `GET /window/usage?range=…&group=agent|user|model|provider|hour` — grouped totals.
- `GET /window/runs?range=…` — run rows with cost and outcome, grouped by `run_id`; a call with no
  run id is returned as its own `synthetic` row so the table can label it "single call".
- `GET /window/team?range=1h|24h|7d` — behind the same management-dashboard switch as the other
  reads. It returns the range aggregate and each team's members (name, status), roles, role bindings
  (member, role, scope type, scope name), and invitations (role, scope, email, expiry, accepted and
  revoked state; never a token or token hash). Per-person spend is attached to a member only when
  the viewer may read it; otherwise member rows carry no spend field and the desktop card shows the
  aggregate-only note. No agents are invented as members.
- All window reads (loopback plus the per-launch secret, ADR 0069), the same rule as the other window surfaces. No write route is added.
- A team role decides whether a person may see another person's spend. The installation owner may;
  otherwise the viewer needs an active membership and a bound grant on the team scope: a
  `team_owner` binding, or a role carrying `usage.read` (seeded on `team_owner` by migration 0177)
  bound to the team. A role with no binding, a project/machine-scope binding, a suspended membership,
  and an expired binding all return aggregate only. No prompt, output, or secret is returned.
- The broadcast uses the same aggregates and the same redaction.

## Privacy and boundaries

- The dashboard is not surveillance of a person's private prompt. It shows task titles, agent
  state, cost, and outcome; summaries are generated from the run, not from a hidden transcript.
- A budget alert does not automatically stop work. It notifies; a policy may hold the fleet, which
  is already a human decision.
- A cost is an estimate until a provider reports it. The UI marks the difference; it never presents
  an estimate as a bill.
- A manager cannot approve an R2 action from the dashboard. Approval stays where the action is.

## Licensing and ffmpeg

For the TV stream, **ffmpeg as an external program is the right first pass**:

- ffmpeg itself is LGPL-2.1-or-later in its default build, but many distributed builds include GPL
  components such as x264 and are GPL. Aerie does not link ffmpeg, so the main binary stays
  Apache-2.0; the user's ffmpeg installation is a separate program.
- If Aerie ever bundles an ffmpeg build, the licence of that build, its source offer, and the
  H.264 patent position become distribution questions. Do not bundle it in the first pass.
- `aerie-broadcast` should detect `ffmpeg`, report its version and build flags, and refuse to start
  with a sentence if it cannot encode. HLS and MPEG-TS are protocol work, not licensed code.
- The broadcast remains optional: no ffmpeg, no stream; the hub view works.

## First slice

1. `usage_events` migration and the write path at the one place provider usage is known.
2. `/window/overview` and `/window/usage` aggregates; tests for the hourly bucket, unpriced calls,
   and a failed call that still has a row.
3. The hub cost badge and hourly strip, fed by those aggregates.
4. The Manage → Overview and Manage → Agents screens.
5. The optional CSV export.
6. `aerie-broadcast` with external ffmpeg, HLS and the HDHomeRun-compatible MPEG-TS path.

## Acceptance criteria

- The hub badge, the hourly strip, and the dashboard KPI read the same number for the same range.
- A running task shows an estimate; a finished task shows the provider's reported tokens and cost.
- An unpriced model says `unpriced`, not `$0.00`.
- The dashboard cannot write, approve, or return a secret.
- The per-person cost is aggregate-only until a team role grants more.
- The stream can be disabled without affecting the hub or the dashboard.
- The full desktop suite and the usage-query tests pass; the hub view still starts no GPU context.

## Open questions

- Does a team administrator see a member's individual spend by default, or only the team total?
- Is a task's cost its model calls only, or does it include the container/machine cost? The first
  ledger is model-only; a machine-cost dimension needs a second meter.
- How long is a usage row kept when the audit chain is kept longer?
- Is a summary generated by the local model, a cheap provider, or a deterministic template? The
  default should be deterministic until a person asks for a narrative.
