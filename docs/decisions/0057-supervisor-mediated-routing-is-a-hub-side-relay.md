# 0057: Supervisor-mediated routing is a hub-side relay with provenance

Status: accepted. Built in §7.49.329. Amended by
[ADR 0060](0060-a-supervisor-chooses-a-relay-target-through-one-gated-tool.md), which adds the
supervisor's routing choice; the hub-side relay and its provenance below are unchanged.

Parent: [docs/README.md](../README.md).

## Context

§7.26 makes supervisor-mediated routing the default across roles: a child asks its supervisor, and
the supervisor routes the request onward. The mailbox had direct delivery and role broadcast only. A
child had no way to send through its supervisor, and a message carried no record that it had been
relayed — so a recipient could not tell a direct message from one the hub carried via somebody else.

The design also gives the supervisor a narrow role (ADR 0053): it dispatches board work and never
approves. A routing loop is the first place a supervisor could quietly become a second model actor,
reading requests and choosing targets. That is a different decision, and this record keeps it out.

## Decision

**The hub carries the message; the supervisor does not choose the target.** `send_message` takes
`via_supervisor: true`. The sender names `to`; the hub checks that the sender is in a squad, that the
target is a bot in the same squad or `human`, and that the squad has a supervisor. A role or group
broadcast is refused, because those already stay in the sender's squad and a relay of a broadcast has
no single target to name. The hub then writes the target's copy.

**Provenance is a column, not a claim.** Migration `0153` adds `mailbox_messages.via`. The stored row
keeps the real `from` (the sender) and records the supervisor's name in `via`; the sender cannot set
either by writing the body. `read_messages` prints `via <name>`, the gate card names the relay, and
the mailbox route carries `via` to the window. A person reading the message sees both who wrote it
and who the hub carried it through.

**The relay inherits every existing mailbox rule.** Hops, the loop window, the per-thread rate, the
inbox depth, expiry, and retention apply to a relayed message exactly as they apply to a direct one.
Routing through a supervisor does not buy a longer thread or a larger inbox.

**A supervisor turn that chooses the target is not built.** No bot reads a request, decides where it
should go, and forwards it. The supervisor row is a name the hub stamps; there is no model call, no
prompt, and no code path from this feature to one. A message that needs a decision still asks a
person, and a bot that needs work done still claims or is assigned a board task.

## Consequences

- A child can address its supervisor without inventing a second mailbox, and the recipient can see
  that the hub relayed the message and through whom.
- Authorship is preserved: the relay does not rewrite `from`, so a reply goes to the bot that wrote
  the request, not to the supervisor that carried it.
- Routing stays deterministic and testable without a provider, which is why it could ship before a
  supervisor turn.
- The supervisor gains no authority by carrying a message. It cannot approve, grant, assign a task,
  or complete one through this path.
- A cross-squad relay is refused rather than silently delivered, so "supervised" does not become a
  way around the squad boundary.

## Alternatives considered

- **A supervisor bot that reads and chooses the target.** Rejected for this build: it would need a
  budget, a capability set, a prompt, a way to audit a choice, and a rule for what happens when the
  supervisor is wrong. The deterministic relay is the part with a correctness question.
- **Relay on the client and let the sender write `via`.** Rejected: a sender could then claim any
  supervisor carried its message. The hub stamps provenance, as it stamps `origin`.
- **Drop provenance and keep only the supervisor's mailbox.** Rejected: a recipient could not tell a
  relayed request from a direct one, and a reviewer could not see that a supervisor was bypassed.
- **Allow a relayed broadcast.** Rejected: a broadcast already targets the sender's squad, and a
  single `via` name would misdescribe a copy fanned out to many recipients.

## References

- [7.26 Agent-to-agent messaging and human relay](../plan/implementation-plan.md#726-agent-to-agent-messaging-and-human-relay)
- [§7.49.329 A child can address its supervisor, and the hub carries it](../plan/implementation-plan.md#749329-a-child-can-address-its-supervisor-and-the-hub-carries-it)
- `crates/hub/src/tools.rs` (`send_message` with `via_supervisor`)
- `crates/store/src/mailbox.rs` (`via`, `New::via`, the envelope and its limits)
- `crates/store/migrations/0153_mailbox_via.sql`
- [operations/messaging.md](../operations/messaging.md) ("Hub-side supervisor relay")
- [ADR 0053: a supervisor assigns work, and it never approves](0053-a-supervisor-assigns-it-never-approves.md)
- [ADR 0054: a budget narrows, a squad pool does not grant](0054-a-budget-narrows-and-a-pool-does-not-grant.md)
