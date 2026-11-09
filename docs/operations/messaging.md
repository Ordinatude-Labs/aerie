# Messaging between bots

A message is a row one bot, or the person, addresses to one recipient. A bot sends one with the
`send_message` tool and reads its own with `read_messages`; the window shows the selected bot's
mailbox and lets the person write into it.

This page covers what this build does. §7.26 of the implementation plan is the whole design, and the
part that is not here is named below rather than implied.

## What a message is

The envelope is §7.26's, stored in `mailbox_messages` (migration `0116`):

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

`kind`, `priority`, and `visibility` are checked in `crates/store/src/mailbox.rs`, not by a SQLite
`CHECK`: a check constraint cannot be widened later without rebuilding the table.

## What this build can and cannot do

**Can:**

- **Direct, bot to bot.** `send_message` addresses one existing bot by name.
- **Notify the person.** `to` may be `human`; the window draws the message for the person in front
  of this hub.
- **Human relay.** The window's relay (`POST /messages`) stores the person's exact words and stamps
  `origin=human`. A bot reading it sees who wrote it, and the badge is the hub's, not the sender's.
- **Expiry.** A message with a `ttl` is skipped by a read once it expires; `mailbox::expire` is the
  prune.

**Cannot, on purpose:**

- **No squad, role, group, or broadcast.** Squads do not exist in this build (ADR 0028). `to` is one
  bot or `human`, and a name with no bot behind it is refused in a sentence. `visibility=squad` is
  recorded because the envelope is §7.26's, and it routes to nobody.
- **No supervisor-mediated routing, loop detection, hop cap, or per-thread message rate.** Each needs
  a supervisor and a thread graph this build does not have.
- **No 90-day retention job.** Only a sender's `ttl` expires a message. A row with no ttl stays until
  it is deleted.
- **No delivery receipt or read marker.** A message is waiting until it is read; nothing records that
  it was.

## The tools

`send_message` is **R1** and `read_messages` is **R0** in `aerie_policy::tools::risk_of`. Sending is a
write another bot will act on, so it passes through the same `Gate` a host command does — a standing
grant, a session grant, the bot's own preference, and otherwise a card — but it is recorded as R1, not
R2: the message stays inside the mailbox.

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

`read_messages` takes `limit` (default 20, at most 100) or a `thread_id` for the conversation in
order. A thread read is scoped to the bot: it returns the messages it sent and the ones addressed to
it, not every message in somebody else's conversation.

## The routes

Both are loopback only, and neither needs an API key — the window's own hub trusts the machine it runs
on (ADR 0032).

- `GET /messages?bot=NAME` returns `{"bot": …, "messages": […]}`.
- `POST /messages` composes a human relay:

```json
{"to": "Aerie", "body": "please check the build", "kind": "relay", "priority": "normal"}
```

  The hub sets `from` to the owner's name and `origin` to `human`; neither is a request field.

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
cargo test -p aerie-hub a_person_relays
cargo test -p aerie-desktop --test chat the_window_reads_the_mailbox
cargo test -p aerie-policy tools::tests::every_tool
```
