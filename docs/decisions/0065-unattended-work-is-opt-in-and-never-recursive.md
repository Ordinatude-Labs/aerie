# 0065: An agent manages unattended work only when a person opted it in, and never from inside a run

Status: accepted. Built in §7.49.345.

Parent: [docs/README.md](../README.md).

Amends: [ADR 0044](0044-the-assistant-acts-through-gated-tools.md). It keeps the gate and the card;
it adds an opt-in and a second refusal in front of three tools.

## Context

The assistant could already create a command schedule at a person's request (`schedule_create`, ADR
0044). It could not create a routine, and it could not list, pause, resume, or remove its own
unattended work. §7.15 asks for routines a person can schedule, and Hermes' rule is stronger than
"a person may ask": a scheduled run must not schedule itself, or unattended work grows a new branch
on every firing and no person can see the tree.

Two risks come with the obvious feature. A bot that can create unattended work on its own turns a
provider reply into work nobody watches. A scheduled run that can call the creating tools turns one
schedule into an unbounded fan-out. Neither is a reason to refuse the feature; both are reasons to
say exactly where the authority comes from.

## Decision

**Unattended work is opt-in per bot, and off is the default.** Migration `0167` adds
`bot_schedule_settings`. A bot with no row has not been opted in. A person turns it on with
`aerie-hub bot cron on <bot>`, which writes one audited row (`bot.schedule_management_changed`);
`aerie-hub bot cron off <bot>` deletes it. The setting grants no other authority. It does not widen
the bot's tool allowlist, budget, project scope, network, or container. It only lets three tools pass
the opt-in check that stands in front of their ordinary gate.

**Three tools, and only these, create or manage unattended work.**

- `schedule_create` (R2) creates a command schedule with `every_secs`, `once`, or a five-field cron
  expression in an IANA zone. The model turns a sentence into the cron fields; there is no
  natural-language parser.
- `routine_create` (R2) creates a routine with a name, prompt, scope, its own bot, an optional
  declared write, a positive budget cap, and cron or interval timing. An empty write is read-only.
- `cronjob_manage` lists (R1), and pauses, resumes, or removes (R2) the caller bot's own schedules
  and routines. It never resolves a row whose `bot` is another bot.

Every call goes through the same gate a person's turn uses. The card is bound to the whole action:
for `routine_create` that includes the prompt, scope, bot, write, cap, and timing. A refusal writes
nothing. A remove is destructive, is carded, and writes an audit row that names the row it removed
because the row itself is gone.

**When the opt-in is off, all three refuse in one sentence that names it.** The refusal comes before
any card is drawn, so a bot nobody opted in cannot make a person answer a request that could not run.
`schedule_list` is unchanged: it reads only.

**A run that nobody started cannot create or manage unattended work.** The routine runner is the one
caller that constructs the tool executor without a model. When that signal is present,
`schedule_create`, `routine_create`, and `cronjob_manage` refuse with a sentence saying an unattended
run cannot manage unattended work, whatever the bot's opt-in says. This is the rule that stops a
routine from scheduling itself forever. A read-only routine already cannot see the three tools; the
refusal covers a declared-write routine, which does see the ordinary catalogue.

**Nothing here approves anything.** Creating a routine does not approve its future writes; those go
through the ordinary gate on every run. The opt-in is not a grant, not a policy mode, and not an
approval. A card answered for `routine_create` approves the routine's definition, not an action it
will later ask for.

## Consequences

- The owner opts a bot in once, and the setting is visible in the command line and audited. A bot
  that was never opted in cannot turn a provider reply into work nobody watches.
- A person still answers a card for each creation, pause, resume, and remove unless a standing grant
  covers that exact action. The opt-in removes the "who may ask" question, not the "may this run"
  one.
- A routine's declared write is a declaration, not a widening: the run gets the ordinary catalogue
  and the ordinary gate, and a read-only routine gets only read tools.
- Recursive scheduling is impossible through these tools. A routine that wants another schedule must
  say so in its output, and a person creates it.
- The in-run signal is the absence of a model on the executor. It is named in
  `Admin::unattended` and in `docs/operations/tools.md`, because a future caller that constructs the
  executor without a model would be treated as a scheduled run.

## Alternatives considered

- **Let a bot create any schedule, with no opt-in.** Rejected: a provider reply would become
  unattended work with no decision by a person, and the card is easy to answer once and forget.
- **Make the opt-in a grant or a policy mode.** Rejected: a grant is bound to one exact action, and
  this is about who may ask at all; a policy mode already answers cards, which is the thing that must
  not happen automatically here.
- **Let `cronjob_manage` reach another bot's rows when the caller names it.** Rejected: one bot
  managing another's unattended work is a capability nobody asked for, and the opt-in is per bot.
- **Allow a scheduled run to create a schedule, and rely on the card.** Rejected: nobody is watching
  a scheduled run, so the card would wait and be refused, or a standing grant would cover the action
  from then on. Either way the fan-out is invisible.
- **Write a natural-language schedule parser.** Rejected: the model already reads the sentence, and a
  second parser is a second set of rules to get wrong. The cron fields are validated by the parser
  the scheduler uses.

## References

- [ADR 0044: the assistant acts through gated tools](0044-the-assistant-acts-through-gated-tools.md)
- [ADR 0045: the assistant works in its own container](0045-the-assistant-works-in-its-own-container.md)
- `crates/policy/src/tools.rs` (`risk_of`, `cronjob_risk`)
- `crates/hub/src/tools.rs` (`schedule_create`, `routine_create`, `cronjob_manage`,
  `Admin::unattended`, `Admin::scheduling_gate`)
- `crates/store/src/schedules.rs` (`may_manage`, `set_may_manage`)
- `crates/store/migrations/0167_bot_schedule_opt_in.sql`
- [operations/tools.md](../operations/tools.md), [operations/routines.md](../operations/routines.md),
  [operations/schedules.md](../operations/schedules.md)
