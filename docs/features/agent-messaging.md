# Agent messaging

Status: partly built. The mailbox exists — direct messages, a role broadcast inside the sender's
squad, a human relay, and a supervisor-mediated relay, with the `origin` stamped by the hub, the §7.26
routing limits (hops, loop window, per-thread rate, inbox depth), and 90-day retention. A message
also carries real delivery and read timestamps (`delivered_at`, `read_at`, migration `0174`): the
bot's ordinary `read_messages` marks the rows it returns delivered and read, and the window's
`POST /messages/read` marks the person's rows in a thread delivered and read when that thread is
opened. The desktop thread groups by `thread_id` and the hub map draws recent traffic. Stored
conversation turns carry optional `sender` and `thread_id` metadata (migration `0175`) so the
transcript can name the bot that answered and offer **Open bot thread** for a real mailbox thread.
Groups and cross-squad direct messages exist; cross-squad role/group broadcast under a grant is
built, while an automatic supervisor turn and a direct bot-to-bot frame across processes are not
built ([ADR 0028](../decisions/0028-phase-7-track-dropped.md), resumed by
[ADR 0047](../decisions/0047-phase-7-is-resumed.md)).

The store is `mailbox_messages` (migration `0116`); `send_message` (R1, through the gate) and
`read_messages` (R0) are the tools. The window reads recent traffic across mailboxes, groups it into
threads in the right column's **Messages** tab, and draws the same traffic as dots on the hub map.
The thread has a reply composer: a human reply goes to the bot whose mailbox is open, in the
thread already on screen. One send is retried automatically when the hub does not answer; a second
failure keeps the text and offers **Retry**.

Parent: [docs/README.md](../README.md).

## Design source

- [7.26 Agent-to-agent messaging and human relay](../plan/implementation-plan.md#726-agent-to-agent-messaging-and-human-relay)
- [The mailbox](../operations/messaging.md)
- [UI design](../architecture/ui.md)

## How the window draws it

The envelope is the source; the interface is a projection of it. The same message must look the same
in the thread, the mailbox, and the live trace. The design is in
[bot-communication.svg](../architecture/assets/bot-communication.svg).

- **Identity.** Sender, recipient, role, kind, origin, and time are text. A bot's colour is on its
  avatar ring, name, and bubble edge — never the only difference between two states.
- **A message** is a bubble: human on the right, bot on the left. Tool work stays a compact activity
  line with the actor beside it; the answer comes first.
- **A handoff** is a centred capsule between the two bots (`Planner → Implementer · packaging · 1 of
  3`), not a bubble from either one. It is the UI for `kind: handoff`.
- **An approval** is an amber card with the exact action, the risk class, and Deny/Approve. It names
  the requesting bot; the Approve control is never drawn in that bot's colour.
- **A long exchange** collapses into “N messages between Planner and Verifier” and expands in place.
- **The mailbox badge** says needs decision, unread, or undelivered from real fields: unread is a
  message addressed to `human` with no `read_at`; undelivered is a message addressed to the
  selected bot with no `delivered_at`. It does not promote every message into the human's
  conversation.
- **A secret** is a reference, never a value in a bubble.

Each transcript row carries the sender and mailbox thread recorded on its message. The assistant
label comes from `sender` when present, falling back to the selected bot's name for an older row
with no sender metadata. A stored assistant turn records the selected bot as `sender` and the
mailbox thread id when the turn belongs to a real mailbox thread. When both map to a known bot and
a loaded mailbox thread, the row offers **Open bot thread**, which selects that bot and opens the
existing Context → Messages filtered view on that thread. A row with no real sender/thread metadata
draws no action rather than inventing one. (UX-02 in the
[desktop usability review](../quality/desktop-usability-review.md).)

The transcript draws the assistant's name, its stored role where one is known, and the message's
local clock time; a stored turn uses the hub's `created_at` timestamp and a live turn uses the local
send/receive time, while a row with no timestamp draws no time. Message bodies are parsed in Rust
into plain paragraphs, list and quote lines, and fenced code blocks with an optional language.
Inline Markdown is reduced to readable text (emphasis markers removed, links shown as label and URL)
and HTML is kept as literal text, never interpreted. Code blocks draw inset and monospaced with their
own **Copy** action. For long mailbox threads, Context → Messages folds the active thread into
“N messages between A and B” until **Expand** is chosen; **Open bot thread** opens the filtered thread
expanded. A conversation search field searches the current transcript and stored conversations
through Rust and shows real matches with excerpts, and a compact outline of the person's turns filters
the transcript to one turn until **Show all** is chosen.

## What is not built

- A cross-process bot-to-bot frame, a group thread, and an automatic supervisor turn. A supervisor
  routes a queued request during its own ordinary model turn with `route_message`.
- A reply control exists and posts the human relay. It does not yet spawn a bot turn; the message
  waits in the bot's mailbox for the bot's own next read.
- Attachment, secret, and approval actions in the thread.
- Per-thread quotas as UI state: the store enforces the hop cap, loop window, hourly rate, and inbox
  depth, and the window does not yet draw them or a stalled thread.

## Open items

- A transcript row tied to a mailbox thread opens the right rail's Context → Messages filtered
  view; a direct bot-to-bot thread surface is not built.
- Fill the routing and delivery sections at the phase gate that implements squads.
