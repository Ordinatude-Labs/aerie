# 0060: A supervisor chooses a relay target through one gated tool

Status: accepted. Built in the Phase 9 supervisor-routing step.

Parent: [docs/README.md](../README.md).

Amends: [ADR 0057](0057-supervisor-mediated-routing-is-a-hub-side-relay.md). The hub still carries
the message and still stamps provenance; this record adds the choice ADR 0057 deliberately left out.

## Context

ADR 0057 made `send_message` with `via_supervisor: true` write the target's copy directly and record
the supervisor in `via`. The supervisor did not choose the target, and its model turn never saw the
request. That kept routing deterministic, but it also meant "mediated" named the hub's hop and not
the supervisor's decision.

The next step needs a supervisor to act on a request: read it, choose a receiver, and forward it.
The risk is that a background loop turns the supervisor into a second model actor with its own
budget, card path, and failure mode. That is not what this step builds.

## Decision

**A relay is a queued request, and the supervisor's ordinary tool turn routes it.** A child's
`send_message` with `via_supervisor: true` writes one row into the squad supervisor's mailbox. The
row is marked as a relay request and records the target the child proposed; the target receives
nothing. `read_messages` shows the proposal.

The supervisor routes with `route_message`, which takes the queued request's identifier and a
target. The tool refuses a caller that is not the squad's supervisor, a row that is not a queued
relay request, a request in somebody else's mailbox, a sender or target outside the squad, an
unknown target, the sender itself, the supervisor itself, and an expired request. It passes through
the same `Gate` as `send_message` before it writes anything.

The forwarded copy keeps the real sender, the request's kind, body, thread, priority, attachments,
and deadline, and records the supervisor in `via`. Its identifier is the request's identifier plus
`~relay`, so a retry of the same choice is idempotent. The choice appends one `supervisor.routed`
audit row naming the request, the forwarded id, the sender, the chosen target, and the proposed
target; it never names the body. The queued request stays visible in the supervisor's mailbox as the
record of what was asked.

**No new authority.** Routing cannot approve, change a role or binding, grant a privilege, change a
budget, spawn or remove a bot, merge, complete a task, or write as the person. There is still no
background supervisor loop, no separate budget, and no second executor.

## Consequences

- A child can ask for mediation without guessing who should receive the work; the supervisor's
  choice is explicit, gated, and audited.
- A target never sees a relay before the supervisor routes it, so "waiting for the supervisor" has
  an observable state rather than being a comment.
- A refused or unknown target writes no mailbox row. The audit chain records successful choices, not
  a delivered request that the supervisor never made.
- The supervisor still spends only what its ordinary turn spends. An installation that never gives
  the supervisor a turn leaves relaying to a person.
- A relay remains inside one squad: the tool does not read a cross-squad grant, and a target outside
  the squad is refused.

## Alternatives considered

- **An automatic supervisor turn in the serving hub.** Rejected for this step: it needs a trigger, a
  second bounded prompt and budget, duplicate-turn protection, and a failure path, and the existing
  routine loop's limits are written for a scheduled routine rather than a mailbox queue.
- **Keep immediate delivery and add a cosmetic choice.** Rejected: the target would already have the
  message, so the supervisor's decision would not be the thing that delivered it.
- **Let the supervisor write the target's copy directly through `send_message`.** Rejected: that
  loses the request row, duplicates the relay validation, and makes the audit unable to say which
  queued request a forwarded copy answered.

## References

- [ADR 0053: a supervisor assigns work, and it never approves](0053-a-supervisor-assigns-it-never-approves.md)
- [ADR 0057: supervisor-mediated routing is a hub-side relay with provenance](0057-supervisor-mediated-routing-is-a-hub-side-relay.md)
- `crates/store/src/mailbox.rs` (`relay_request`, `relay_target`, `get`)
- `crates/hub/src/tools.rs` (`send_message` with `via_supervisor`, `route_message`)
- `crates/store/migrations/0162_mailbox_relay_request.sql`
- [operations/messaging.md](../operations/messaging.md)
