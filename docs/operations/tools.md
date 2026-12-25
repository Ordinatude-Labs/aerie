# Tools

What the assistant can do, what it will not do, and what a person is asked about.

The decision is [ADR 0044](../decisions/0044-the-assistant-acts-through-gated-tools.md); where the work
happens is [ADR 0045](../decisions/0045-the-assistant-works-in-its-own-container.md).

## The rule

**An action a model proposes is never self-authorising.** The model can ask for anything; the hub decides
what runs. Three statements, and everything below follows from them:

1. **The container is the boundary.** A bot works in its own container, on one directory of this machine.
   What happens inside that box is ordinary work and raises no card — a hundred commands do not ask a
   hundred times. A bot with no image of its own still asks for a container: an empty image is the
   machine's default image, never the host. The only tool that reaches the host is `run_host`.
2. **Leaving the box is a privilege.** A command on this machine, or work that will run later with nobody
   watching, is asked about: a card with the exact action on it, answered once, for the session, always,
   or refused.
3. **A refusal is an answer to the model.** It is one sentence in a `Tool` message, so the model can adapt
   instead of retrying the same thing. It is never an end of the conversation.

## The tools

| Tool | Where it acts | Risk | Asked about |
| --- | --- | --- | --- |
| `read_file` | A file in the bot's workspace | R0 | no |
| `list_files` | A directory in the bot's workspace | R0 | no |
| `schedule_list` | The bot's own scheduled tasks | R0 | no |
| `write_file` | A file in the bot's workspace | R1 | no |
| `run` | A command in the bot's container | R1 | no |
| `run_subtask` | One text task on a cheaper model | R1 | no; refused when delegation is off |
| `pin_memory` | A memory entry the bot owns | R1 | no |
| `edit_memory` | A memory entry the bot owns | R1 | no |
| `run_host` | A command on this machine | the action's class | **yes for R2/R3** |
| `schedule_create` | A command that will run later | R2 | **yes** |
| `routine_create` | The assistant that will run later | R2 | **yes** |
| `cronjob_manage` (list) | This bot's own schedules and routines | R1 | no |
| `cronjob_manage` (pause, resume, remove) | This bot's own schedules and routines | R2 | **yes** |

The table is `aerie_policy::tools::risk_of`, in code, and a test asserts that every name the catalogue
offers has a class and a sentence. A name the table does not know is **R2**: an unclassified tool is one
nobody has thought about, and the safe direction for that is to ask.

The class a **card and an audit row carry** is the class of the action, not of the name: the gate asks the
argv classifier — the same `PolicyEngine` the machine uses when it queues the job — so `run_host` with
`ls` is R0 and `run_host` with `curl` is R2. The name's class is what an action the classifier cannot read
falls back to, and an action the classifier cannot answer for is R2, never a pass.

### What each one will not do

- **`read_file`, `write_file`, `list_files`** resolve the path inside the bot's workspace first. An
  absolute path, a `..`, a drive letter or a backslash is refused by name; then the joined path is
  canonicalised and compared with the canonical workspace, so a symbolic link somebody left in the way is
  a refusal rather than a door.
- **`run`** gets the bot's container, with no capabilities, no new privileges, the configured memory, CPU
  and PID limits, and the network its policy names — `off` unless a person turned it on. The image is the
  bot's, and the agent refuses one that is not on its allowlist. A bot with no image of its own asks for
  the machine's **default** image (an empty name, `Some("")`), which the agent resolves — and refuses in a
  sentence when it has no default. It never falls back to running the command on the host.
- **`run_host`** runs the job with no container, so it is asked about first. There is no way for the model
  to answer its own card.
- **`schedule_create`** writes a schedule for **this bot**, in **its own workspace**, with **its own
  image**. It cannot schedule work for another bot or another machine, and the schedule appears in the
  window's Upcoming list as soon as it exists. It takes `every_secs`, `once` with `after_secs`, or a
  five-field `cron` expression with an IANA `timezone`; it cannot take an interval and a cron rule
  together. The cron expression is checked by the parser the scheduler uses, so a typo is refused
  with that parser's sentence rather than stored for the first tick to fail on.
- **`routine_create`** writes a routine for **this bot**. It cannot name another bot: a routine runs
  an assistant, and one bot does not schedule another's. The routine is read-only unless the call
  declares a write, and a declared write still runs through the ordinary card on every firing. The
  store's own sentences bound the name, the prompt, the scope, and the cap.
- **`cronjob_manage`** acts only on rows whose `bot` is the caller. A list is a read. A name that
  matches both a schedule and a routine is refused rather than guessed at. A remove is destructive,
  is carded, and writes `cronjob.removed` with the kind, name, and timing of the row it deleted,
  because the row itself is gone.
- Nothing here writes a secret, reads one, or can be pointed at one.

## Unattended work is opt-in, and never recursive

Creating or managing work that runs with nobody watching needs two decisions, not one. The first is
the person's card, exactly as before. The second is a **per-bot opt-in**, off by default:

```
aerie-hub bot cron on planner     # audited; the bot may now ask for its own schedule
aerie-hub bot cron off planner    # deletes the opt-in; off has one spelling
```

The opt-in is not a grant and not a policy mode. It does not widen the bot's tools, budget, projects,
network, or container. It only lets `schedule_create`, `routine_create`, and `cronjob_manage` reach
their ordinary gate. When it is off, all three refuse in one sentence naming the opt-in, before any
card is drawn.

A run that a routine started cannot create or manage unattended work, whatever the bot's opt-in says.
The routine runner is the one caller that runs the tool loop without a model on the executor, and the
three tools read that signal. A read-only routine never sees them; a declared-write routine sees the
ordinary catalogue and is refused by the tools instead. This is the rule that stops a schedule from
scheduling itself forever. A routine that wants another schedule says so in its answer, and a person
creates it.

Nothing in this path approves anything. A card for `routine_create` approves the routine's definition
— its prompt, scope, bot, write, cap, and timing — not an action a later run will ask for. Each run
still meets the gate.

## The card

The four answers, and exactly what each one does:

| Answer | What it grants | Where it lives |
| --- | --- | --- |
| **Allow once** | This exact action, this time. A single-use grant is **spent** before the call runs, so two calls that race cannot both use it. | The store, as a `once` row |
| **This session** | This exact action until the hub stops. Gone on restart, and the card comes back. | Memory, in the hub process |
| **Always** | This exact action until somebody revokes it. | The store, as an `always` row |
| **Refuse** | Nothing. The model is told in one sentence. | The store, as a `refused` row |

A grant is bound to the **hash of the exact action**, not to a tool and not to a pattern: "allow
`git status`" is not "allow `git`". The hash is `aerie_store::privileges::action_hash` over the canonical
JSON of the action, and the same hash is in the audit row.

**Settings lists every grant that stands**, with the promise it makes and the way out of it. A session
grant says "until this hub stops", because that is a different promise from "always". It is in the same
list as the others and it is revoked the same way: a session grant is the hub process's memory, so the
revocation drops the memory first and the row that recorded the answer after it — a crash between the
two leaves no grant behind. A session answer whose memory is gone (a restart is the ordinary way) is not
offered as a grant, because it is not one.

**The image is in Customize too.** A bot's `image` is the container its work runs in, and **Customize**
shows it beside the workspace and the network policy. An empty field means the machine's **default
image** — still a container, never the host. Saving it writes the row and starts nothing.

**No default and no timeout.** A card that expired into "allow" would be a permission nobody gave; a card
nobody answers is refused, with a sentence saying so, after five minutes.

## The audit

One row per call: the tool, the hash of the action, the risk class, the decision, and **the length of the
result**. Never the result itself — a tool's output can be a file's contents, and the chain is a record of
what happened, not a copy of what was read.

A failure to write the row is logged loudly and does not stop the turn: the call has already happened, so
stopping would leave the model with no result and the person with no explanation.

**A permission is three events of its own**, because a call row cannot say who was asked or what they
answered:

| Event | Written when | Carries |
| --- | --- | --- |
| `privilege.request` | a card is raised for an exact action | the bot, the tool, the action's hash, and the action **as the card drew it** |
| `privilege.decision` | a person answers the card | the same four, the answer (`once`, `session`, `always`, `refused`), and who answered |
| `privilege.use` | a call runs because a grant covered it | the same four, which grant (`once`, `session`, `always`, or `full` for the bot's own preference), and the class the gate decided |
| `privilege.revoke` | a person takes a grant back | the bot, the tool, the action's hash, and who revoked it — read **before** the grant is deleted, because an entry that names nothing records nothing |

The result is never in any of them, and the arguments are never there beyond what the card showed. One
`always` answer is **one** `privilege.decision`; every call it covers is its own `privilege.use`, which is
the difference between a decision and its use. A card answer is the decision, so the call that was waiting
on it writes no use row; the grant-covering path does. A failure to write one is logged and does not stop
the card or the call, the same rule the call row follows.

The class the row carries is the **action's**, wherever the action could be read: the gate's classifier
for a gated tool, and the same classifier for `run` and `list_files`, whose work inside the container has
no gate. A `run` of a `sudo` argv is filed as R3 and not as the tool's R1 — the queue refuses it because
it carries no approval, and the record has to say what was asked for, not what the tool is called. The
class is never lower than the tool name's own.

## Full permissions

A bot can be set to answer its own requests — the **Allow all** control beside the model picker, saved as
the bot's preference and always shown. It is a preference and not a grant:

- it covers what the box does inside the boundary, and host actions **below R2**;
- it answers the *card*, never a **refusal**: what the policy refuses stays refused;
- **it never covers a destructive (R2) or critical (R3) action.** Those raise the card in every mode,
  for every bot, whatever the preference says — `aerie_policy::RiskClass::always_needs_approval` says no
  policy mode changes that, and the gate now obeys it instead of returning allowed before it had
  classified the action. A full bot's host `ls` runs; its host `curl` still asks;
- it never writes a standing grant, so turning it off leaves nothing behind;
- it does not open the network, the sandbox, or the container;
- every call it allows is recorded as allowed, under the class of the action it decided.

## Typed subtasks

`run_subtask` delegates one closed kind of text work to a cheaper model. With no secret, it is one
model call with no tool catalogue: the subtask row has no tool subset, and the runner passes none.
With a secret, it is one model call plus one job in the bot's container (see below). In both shapes
it cannot approve anything, change policy, write outside its container, or delegate further.

**The conversation's tree.** The window's right rail has a **Subtasks** tab for the stored conversation
that is open. It reads `GET /window/subtasks?conversation=<id>`, which is the same window-only read-only
prefix the other window surfaces use. Each row carries its parent, depth, kind, state, provider, model,
tokens, cost, and a result sentence, so a child is drawn under the subtask that asked for it. The input
and answer are **not** sent whole: the hub runs both through the same redactor it uses before storing a
memory or a trace and clips each to one short line. The tree is for reading what happened and what it
cost, not for replaying the text the child was given.

The conversation identifier travels in `x-aerie-conversation`, honoured only from the window (loopback
plus its per-launch secret, ADR 0069), beside the existing bot header. A subtask started by a turn is filed under that conversation. A turn with no stored
conversation still runs the subtask, but the row has no conversation to appear under. Each row also
names the machine and job when the subtask had a process, so the tree and the secret card can be read
together.

**A failed schema check escalates once.** When a subtask declares an output schema and the cheap model's
answer does not match it, the runner retries once on the model the parent conversation was using, if that
model was recorded on the subtask row. The retry uses the same route, grants, and budget ceiling as the
first call; the first call's spend is counted too. The retry is an audit row (`subtask.escalated`) naming
the model it came from and the model it went to, and the subtask row stores the model that actually
answered. With no recorded parent model the subtask fails with the sentence it always used, which the
design allows.

**A subtask that needs a secret runs as a job.** The model-only subtask has no process, so a lease
had nowhere to deliver. `run_subtask` now accepts `argv` and `secret` together: the hub starts the
subtask with its usual kind, depth, concurrency, and budget rules, queues one job on the parent
turn's machine in the bot's container, and attaches the job to the subtask row. The job declares the
secret through the existing flow, the owner answers the same card, and the agent injects the value
into that job's child. The card names the subtask and its kind, and the tree names the machine and
job. The model sees the redacted process output, never the value. The job is still a container
job, never the host; a subtask still cannot approve, change policy, write outside its container, or
delegate further. A subtask model has no tool catalogue, so the parent turn declares the process
and the secret rather than the subtask model asking mid-turn. [ADR 0063](../decisions/0063-a-subtask-that-needs-a-secret-runs-as-a-job.md)
records the boundary.

## What is not built

- **`list_files` runs the box's own `ls`.** The agent protocol has a read, a write and a result, and no
  listing request; inventing a fourth message for one tool is a bigger change than the tool is worth. The
  cost is stated rather than hidden: an image without `ls` answers "not found", and the model is told
  that instead of being handed an empty list that looks like an empty directory.
- **A network allowlist for a container.** A container has no interface or the machine's own; "these three
  hosts" is a rule a namespace inside the container would have to make. Asking for it is refused, in a
  sentence naming the two that work.
