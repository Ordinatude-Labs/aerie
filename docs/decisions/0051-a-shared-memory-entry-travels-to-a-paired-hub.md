# 0051: A shared memory entry travels to a paired hub, and nothing else does

Status: draft (Version 2, not in release 1.0).

Parent: [docs/README.md](../README.md).

## Context

Long-term memory holds sentences a bot was told: facts, preferences, procedures, decisions, and
lessons, each with a scope, a source, an author, and an expiry (§7.35). The store, the tools, the
embeddings, the expiry sweep, and a window surface are built. Peer sync is the one half the design
names and the build does not have.

Memory is the most personal table in the installation. A `user` entry is about one person; a
`machine` entry names a host; a `conversation` entry is a sentence from one conversation. A
`workspace` or `squad` entry is a claim about shared work, and that is the only kind a team might
legitimately want on both installations.

Federation already signs and replay-protects every message, and a pairing names one team. That is a
transport for statements, not a licence to mirror a table: a peer that could enumerate memory could
read a person's preferences by asking. The existing §7.45.10 artifact list answers this shape for
projects and reviews, and `federation::NOT_IMPLIED` refuses artifacts a pairing does not carry.

## Decision

Memory travels only when a person shares an entry, and only on the scopes that describe shared work.

- **Opt-in per entry, set by a person.** A new `memory.shared` flag defaults off. `remember`,
  `edit_memory`, and the window's add form never set it. A person shares an entry in the window or
  with `aerie-hub memory publish`; an imported entry is never shared again automatically.
- **Only `workspace` and `squad` entries may be shared.** A `user`, `machine`, or `conversation`
  entry is refused, naming the scope: those scopes name one person, one host, or one conversation,
  and a pairing is between installations rather than those subjects.
- **Push only.** `aerie-hub memory sync <peer> --scope workspace --scope-key <key>` sends the live
  shared entries of one scope in one signed `memory.share` message. There is no operation that asks
  a peer for its memory, so a peer cannot enumerate what was not pushed.
- **An imported entry is a local row with a provenance.** The receiver stores it with `origin_peer`
  set to the sender's fingerprint and `origin_id` set to the sender's entry identifier, and a unique
  index on the pair makes a second delivery a no-op. The text, kind, source, author, confidence, and
  expiry are kept; the pin is not, because pinning is a local ordering choice.
- **Unsharing stops the next push and retracts nothing.** A message already delivered is a row on
  another installation. The sender's own copy stays authoritative, and the receiver can forget the
  imported entry like any other.
- **The peer is named, the person is not.** The sender's account identifier is not in the body; the
  author string is the one already stored, and the provenance is the peer's signing fingerprint.

## Consequences

- `memory.share` joins the artifact list a pairing carries, and `aerie-hub peer artifacts` prints it.
- A shared entry that is later forgotten, edited, or expired is not updated on the peer by this
  operation: sync is a copy, and a correction is a new push of the current rows. The plan's design
  asks for sync, not replication.
- The window shows the flag and the origin so a person can tell their own sentence from a peer's.
- Nothing about model calls changes: this is hub-to-hub, and memory still does not travel to a model
  unless the conversation's switch allows it.

## Alternatives considered

- **Mirror every `workspace` entry to the peer.** Rejected: a workspace can hold a private claim,
  and the absence of an explicit act is not consent.
- **A pull operation the peer may call.** Rejected: it makes enumeration the permission, and a
  pairing names a team rather than granting a read of everything the team ever wrote down.
- **Ship embeddings with the entries.** Not now: a vector is only comparable within one embedding
  model, and a receiver that has not chosen the same model would store a value it can never use.

## References

- [7.35 Long-term memory](../plan/implementation-plan.md#735-long-term-memory)
- [§7.45 Teams and cross-user collaboration](../plan/implementation-plan.md#745-teams-and-cross-user-collaboration-version-2)
- [ADR 0005: Federated teams for version 2](0005-federated-teams-v2.md)
- [Features: memory](../features/memory.md)
