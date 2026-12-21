# Messaging between bots

A message is a row one bot, or the person, addresses to one recipient. A bot sends one with the
`send_message` tool and reads its own with `read_messages`; the window shows the selected bot's
mailbox and lets the person write into it.

This page covers what this build does. §7.26 of the implementation plan is the whole design, and the
part that is not here is named below rather than implied.

## What a message is

The envelope is §7.26's, stored in `mailbox_messages` (migration `0116`, extended by later mailbox
migrations):

| Field | Meaning |
|---|---|
| `message_id` | the sender's own identifier, and the idempotency key. A second send with the same id is the same message, even after a retry; reusing it for a *different* message is refused |
| `thread_id` | the conversation. A reply joins its parent's thread; a new message starts one named for itself |
| `from`, `to` | one bot's name, or `human` |
| `kind` | `request`, `response`, `inform`, `handoff`, `relay`, `escalation` |
| `priority` | `low`, `normal`, `high`, `blocking` |
| `reply_to`, `correlation_id` | the message this answers, and the wider piece of work |
| `origin` | `human`, `bot`, `system`, or `trigger` — **stamped by the hub**, never by the sender |
| `deadline`, `ttl` | when it is needed by, and how long it stays deliverable |
| `visibility` | `private`, `squad`, or `human_visible` (recorded; see the scope note) |
| `body` | what it says. At most 8192 bytes, and no secrets |
| `attachments` | **references only** — a path in the sender's workspace or an artefact id, one per line. There is no column for content |
| `grant_id` | the squad grant a cross-squad message was sent under; empty inside one squad |
| `delivered_at` | when the message was returned to its recipient or its thread was opened; null while waiting |
| `read_at` | when the recipient read the message; null while unread |

`kind`, `priority`, and `visibility` are checked in `crates/store/src/mailbox.rs`, not by a SQLite
`CHECK`: a check constraint cannot be widened later without rebuilding the table.

## What this build can and cannot do

**Can:**

- **Direct, bot to bot.** `send_message` addresses one existing bot by name. A bot in another squad
  is reachable only under a live grant from the sender's squad to the target's squad (see below).
- **Cross-squad direct, by explicit grant.** A person makes a one-directional grant with
  `aerie-hub message grant --from-squad A --to-squad B`. While it is live, a bot in squad A may send
  a direct message to a bot in squad B. The message records the grant in `grant_id`, the send writes
  one `mailbox.cross_squad` audit row naming the grant and both squads, and revoking the grant stops
  the next message. The reverse direction needs its own grant, and a grant for one pair reaches no
  other pair.
- **Broadcast to a role.** `send_message` with `to_role` writes one copy for every other enabled
  member of that role in the sender's squad, in name order. A role nobody else holds, a sender in no
  squad, and a body naming both `to` and `to_role` are refused before anything is written. A retry
  with the same `message_id` re-addresses the same copies. The role may be one of the seven built-ins
  or a custom role name.
- **Broadcast to a group.** A person creates a named group with `POST /groups` and adds bots from one
  squad to it. `send_message` with `to_group` writes one copy for every other enabled member of that
  group in the sender's squad, in name order. The sender is excluded, a member that left the squad
  or was disabled is skipped, and an empty group is refused before the gate. The copies use the same
  identifiers and retry rule as a role broadcast.
- **Cross-squad role or group broadcast under a grant.** `send_message` with `to_role` or `to_group`
  and `to_squad` names another squad by name or identifier. A live directional grant from the
  sender's squad to that target squad is required; the tool refuses before the gate without one, and
  the store checks each copy's `grant_id` again. Recipients are only enabled bots in the target
  squad; each copy records that grant and writes its own `mailbox.cross_squad` audit row. `to_squad`
  is refused with a direct `to` and omitted means the sender's own squad.
- **Supervisor-mediated relay.** `send_message` with `via_supervisor: true` and `to` queues a relay
  request in the squad supervisor's mailbox. The sender names the target it proposes, but nothing
  reaches that target yet. The supervisor chooses with `route_message`, which writes the forwarded
  copy to a bot in the same squad, keeps the real sender, and names the supervisor in `via`. The
  sender, the proposed target, and the chosen target must all be in that squad; a squad with no
  supervisor cannot queue one.
- **Notify the person.** `to` may be `human`; the window draws the message for the person in front
  of this hub.
- **Delivery and read state.** A bot's ordinary `read_messages` returns waiting rows and marks those
  rows' `delivered_at` and `read_at` in the same transaction. A `thread_id` read is a transcript read
  and does not mark delivery. Opening a thread in the window calls `POST /messages/read`, which marks
  the messages addressed to `human` in that thread delivered and read. The mailbox badge counts
  needs-decision, unread, and undelivered rows from these fields.
- **Human relay.** The window's relay (`POST /messages`) stores the person's exact words and stamps
  `origin=human`. A bot reading it sees who wrote it, and the badge is the hub's, not the sender's.
- **Expiry.** A message with a `ttl` is skipped by a read once it expires; `mailbox::expire` is the
  prune, and the serving hub runs it every minute.
- **Routing limits.** §7.26's hop cap, loop window, per-thread rate, and inbox depth are enforced by
  the store on every send. A message that would pass one is refused, and a `mailbox.limit` audit row
  names the thread, the parties, and the limit but never the body.
- **Retention.** The serving hub deletes ordinary traffic after 90 days and an escalated decision
  after a year, counted from when the hub received it.

**Cannot, on purpose:**

- **No automatic supervisor turn or cross-process agent frame.** A relay stays inside the sender's
  squad even when a cross-squad grant exists: only direct messages and role/group broadcasts with
  `to_squad` cross, and only under a grant. The supervisor routes a queued request during its own
  ordinary model turn; there is no separate background loop that reads relays and calls the model,
  and no path from routing to approving, changing a role or budget, or speaking as the person.
  `visibility=squad` is recorded because the envelope is §7.26's, and it routes to nobody.
- **No cross-machine delivery receipt.** Delivery and read timestamps are recorded on this hub's
  row; a peer hub's copy does not report back a remote read marker.

## Limits and retention

| Rule | Default | What a caller reads |
|---|---|---|
| Hops per thread | 6 | “this message would be hop 7 of a thread that stops at 6” |
| Identical reply inside the window | 120 seconds | “that is a loop, and routing stopped” |
| Messages per thread per hour | 60 | “this thread already holds 60 messages in the last hour” |
| Undelivered messages per mailbox | 500 | “Builder has 500 messages waiting” |
| Ordinary retention | 90 days | deleted by the serving hub's minute |
| Escalated decision retention | 1 year | deleted by the serving hub's minute |

The hop count is stored on the row (`hops`, migration `0152`), so a reply is one deeper than its
parent and a pruned parent does not make an old thread look new. The limits are refusals, not
truncations or silent drops, and each writes one `mailbox.limit` audit row with a reason (`hops`,
`loop`, `rate`, or `inbox`). A notification rule that reads the chain can deliver that alert to the
person; the mailbox itself never invents a message.

## The tools

`send_message` and `route_message` are **R1** and `read_messages` is **R0** in
`aerie_policy::tools::risk_of`. Sending, and a supervisor's routing choice, are writes another bot
will act on, so they pass through the same `Gate` a host command does — a standing grant, a session
grant, the bot's own preference, and otherwise a card — but they are recorded as R1, not R2: the
message stays inside the mailbox.

```json
{
  "to": "Builder",
  "body": "run the test suite on main",
  "message_id": "b7e2-request-1",
  "kind": "request",
  "priority": "high",
  "ttl_secs": 3600
}
```

Keep `message_id` the same when retrying. The store answers a repeated id with the row that is
already there; that is what makes delivery idempotent.

Use `to_role` instead of `to` to reach every other member of one role in your squad, or `to_group` to
reach every other enabled member of a named group in your squad. A direct `to` may name a bot in
another squad only while a live grant runs from your squad to theirs; `to_role` and `to_group` never
cross a squad boundary, and `via_supervisor` stays inside your squad. Give exactly one of `to`,
`to_role`, and `to_group`. The copies share the thread and the body, and their identifiers are the
base followed by `~1`, `~2`, and so on, so the same retry does not duplicate them.

```json
{
  "to_group": "reviewers",
  "body": "please review the build",
  "message_id": "build-review-7"
}
```

A supervisor reads a queued request with `read_messages` — the line says `relay request for TARGET`
— and routes it with `route_message`. Only the squad's supervisor may call this tool; it refuses a
non-supervisor, a message that is not a queued relay request, a sender or target outside the squad,
an unknown target, the sender itself, and an expired request. The forwarded copy keeps the sender and
the request's kind, body, thread, and attachments, records the supervisor in `via`, and appends one
`supervisor.routed` audit row naming the request, the forwarded id, the sender, the chosen target,
and the target the child proposed. Routing grants no approval and changes no role or budget.

```json
{
  "message_id": "b7e2-request-1",
  "to": "Implementer"
}
```

`read_messages` takes `limit` (default 20, at most 100) or a `thread_id` for the conversation in
order. An ordinary read returns the waiting rows addressed to the bot, newest first, and marks the
rows it returns delivered and read. A thread read is scoped to the bot and returns the messages it
sent and the ones addressed to it, not every message in somebody else's conversation; it is a
transcript read and leaves delivery state unchanged.

## The routes

All are loopback only, and none needs an API key — the window's own hub trusts the machine it runs
on (ADR 0032).

- `GET /messages?bot=NAME` returns `{"bot": …, "messages": […]}` including `delivered_at` and
  `read_at`.
- `POST /messages/read` marks the person's messages in one thread delivered and read:

```json
{"thread_id": "THREAD_ID", "bot": "Aerie"}
```

  It returns how many rows were marked; rows addressed to a bot keep their own state.
- `POST /messages` composes a human relay:

```json
{"to": "Aerie", "body": "please check the build", "kind": "relay", "priority": "normal"}
```

  The hub sets `from` to the owner's name and `origin` to `human`; neither is a request field.
- `GET /groups?squad=ID` lists that squad's groups and their members. `squad` may be omitted to use
  the installation's default squad.
- `POST /groups` creates a group, changes its members, or removes it. The same response shape as
  `GET` comes back after every change. Actions are:

```json
{"action": "create", "squad": "SQUAD_ID", "name": "reviewers"}
{"action": "add-member", "squad": "SQUAD_ID", "name": "reviewers", "bot": "Verifier One"}
{"action": "remove-member", "squad": "SQUAD_ID", "name": "reviewers", "bot": "Verifier One"}
{"action": "remove", "squad": "SQUAD_ID", "name": "reviewers"}
```

  A group belongs to one squad. A bot can be added only when it is in that squad, and a group in
  another squad is not addressable through this one. Creating a group grants no permission: a
  message still passes the same `Gate` as any other `send_message`, and `to_group` has no meaning
  outside the sender's squad.

  The desktop window draws the selected squad's groups in the SQUAD panel, under **MESSAGE GROUPS**.
  It lists each group and its members, and lets a person create a group, add or remove a member, or
  remove a group. The controls use these `GET` and `POST /groups` routes, so the window shows the
  hub's own refusal sentence rather than replacing it, and a change made here is the change a bot's
  `to_group` addresses on its next send. A group made here is still not a grant: the message passes
  the gate, and a bot outside the squad cannot be added.

## Squad message grants

A grant is a person's explicit permission for one squad's direct messages to reach one other squad.
It is created and revoked on the command line by an enabled owner:

```
aerie-hub message grant  --from-squad A --to-squad B
aerie-hub message revoke --from-squad A --to-squad B
aerie-hub message grants [--squad A]
```

The grant is directional: `A -> B` lets a bot in A write to a bot in B, and B writing to A needs its
own row. Both squad owners can see it, because `message grants --squad A` returns every grant naming
A on either side. Revoking keeps the row in `revoked` state with the person and time, so the history
is not lost; granting the pair again makes a new live row. Every create and revoke appends an audit
row, and a message sent under a grant records its `grant_id` and appends one `mailbox.cross_squad`
audit row with the sender, recipient, and both squads.

A cross-squad message still passes the same `Gate` as any other `send_message`. A grant widens where
a direct message may go; it does not bypass the loop, hop, rate, inbox, body, or secret rules.

## Limits and secrets

A body larger than 8192 bytes is refused with the limit in the sentence. It is never truncated: a
message cut mid-sentence reads as a whole message and the recipient cannot tell what it lost.

A body that matches a credential shape — the same patterns `aerie_core::Redactor` removes from job
output — is refused too. A message never carries a secret. Put the value in the vault and name the
entry.

## Verifying it

```
cargo test -p aerie-store mailbox
cargo test -p aerie-hub a_message_from_a_bot
cargo test -p aerie-hub a_cross_squad_message
cargo test -p aerie-hub a_group_message
cargo test -p aerie-hub a_supervisor_routes_a_relay
cargo test -p aerie-hub a_person_makes_a_group
cargo test -p aerie-hub a_person_relays
cargo test -p aerie-hub message_grant_actions
cargo test -p aerie-desktop --test chat the_surfaces_read_the_hub_with_no_key
cargo test -p aerie-policy tools::tests::every_tool
```
