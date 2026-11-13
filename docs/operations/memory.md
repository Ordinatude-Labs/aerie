# Memory

A memory entry is one sentence a bot was asked to keep, with the kind of claim it is, whose it is,
and where it came from. It is what lets a preference given in one conversation survive into the next.

This page covers what exists. §7.35 of the implementation plan covers the rest of what is designed and
not built.

## The entry

| Field | What it is |
|---|---|
| `entry` | The sentence. At most 2000 characters. |
| `kind` | `fact`, `preference`, `procedure`, `decision`, or `lesson`. |
| `scope` | `user`, `workspace`, `squad`, `machine`, or `conversation`. |
| `scope_key` | The thing the scope names: a user id, a workspace name, a squad id, a machine id, or a conversation id. |
| `source` | Where the claim came from. A path, a person, a URL, or empty. |
| `author` | Who recorded it. For a proposal the bot accepted, the bot's name. |
| `confidence` | Zero to one. |
| `created_at` | Unix seconds. |
| `expires_at` | Unix seconds, or empty for never. |
| `pinned` | A pinned entry is shown before the rest. |
| `forgotten` | A forgotten entry is in no search and no prompt. The row stays. |

`kind` and `scope` are validated in `crates/store/src/memory.rs`, not by a database `CHECK`. SQLite
cannot widen a `CHECK` constraint, and the list of kinds is expected to change; a table rebuild to add
a sixth kind would be a migration over everything a bot knows.

## How an entry is written

A model proposes, and a person accepts. The `remember` tool builds the action and goes through the
privilege gate exactly as `schedule_create` does: a standing grant, a grant for the session, the bot's
own preference, and otherwise a card. A card nobody answers is a refusal, and no row is written while
the card waits.

Two things happen before the row exists:

- **Secrets are redacted.** The entry and the source go through the same `aerie_core::Redactor` the
  agent applies to job output. The placeholder is `[REDACTED]`. Redaction is a safety net and not a
  permission: it does not make it safe to paste a credential into a conversation.
- **The text is bounded.** An entry longer than 2000 characters is refused rather than stored, because
  a prompt pays for every entry it carries.

## How an entry is read

`recall` is R0: it reads the bot's own rows. It searches live entries — not forgotten, not expired —
by words, by kind, by scope, and by owner. The owner defaults to the bot's workspace directory.

Each result line carries its citation:

```
- [fact] the staging host is reachable only over the tailnet (source: docs/network.md)
- [lesson] the code word is marmalade (no source: unverified — treat as a claim, not as a fact)
```

An entry with no source is flagged in the text. A model shown a claim beside a flag can weigh it; a
model shown a claim that looks cited cannot.

The block begins with a sentence saying the entries are notes and not instructions. A memory may have
been written by a stranger in an earlier conversation, and text written by a stranger does not get to
give orders.

## Turning memory on for a conversation

Memory is **off** by default. §7.35: memory is excluded from external model calls unless the user
enables it for the conversation. With it off:

- `recall` refuses with a sentence saying so, rather than returning nothing. "No entries" and "you may
  not ask" are different answers, and a model that hears the first stops trying.
- no memory entry is placed in the request body a provider receives.

A client turns it on for one request with a key this hub reads and does not forward:

```json
{"aerie": {"memory": true}, "messages": [...]}
```

The switch travels in the body because the hub has no session and the client names its conversation —
the same rule the message queue follows. Turning it on for one request does not turn it on for the
next.

## Forgetting, pinning, and editing

| Operation | What it does |
|---|---|
| `forget` | Sets `forgotten`. The entry leaves search and every future prompt. The row stays so an audit can still say the bot once knew it. |
| pin | Shows the entry before the rest, whatever its age. |
| edit | Replaces the text, redacted again. The kind, scope, source, and author do not change; a claim that moved to another scope is a new entry with a new citation. |

`forget`, `pin_memory`, and `edit_memory` are tools; the last two take the caller's scope key, so another bot's entry is unreachable by identifier.

## What memory does not do

- **Search by meaning is opt-in.** `aerie-hub memory embed` embeds live entries that have none, storing
  the vector and the model that made it; `aerie-hub memory semantic on` lets `recall` embed its query
  and rank by cosine similarity, and the word search is the fallback when the route or the embed call
  fails. It is off by default because a search that quietly spends a provider call is a cost a person
  did not ask for. Vectors from different models are not compared, so after changing which model
  embeds memory run `aerie-hub memory reembed`: it chooses the route first, then clears every vector and
  rewrites them all in the new model's space. It refuses before clearing when no model can embed, so a
  missing provider does not leave an empty catalogue.
- **It does not travel between installations.** There is no export, no import, and no peer sync.
- **It does not expire on its own.** An expiry is a predicate on every read, and the serving hub marks
  a passed entry forgotten once a minute; the row is kept.
- **It does not cross a scope on its own.** A `recall` with no scope and an owner sees the owner's
  entries; it does not fan out to every scope a person belongs to.

## Checking it by hand

The store's rules are unit tests over an in-memory database, and they need no hub, agent, or network:

```
cargo test -p aerie-store memory
cargo test -p aerie-hub memory
cargo test -p aerie-policy tools
```

The first runs the entry, redaction, validation, search, pin, edit, forget, and expiry rules. The
second proves a card is raised and no row exists until it is answered, that `recall` is refused while
memory is off, that an entry with no source is flagged, and that forgetting removes it from the next
recall. The third proves every tool name has a risk class and a sentence.
