# 0023: A peer may act on nothing in 1.0, and the refusal names each operation

Status: accepted, built in §7.49.189.

Parent: [docs/README.md](../README.md).

## Context

Federation lets two installations, each with its own store, coordinate work: a peer can ask for an
R0 or R1 command and read the result, and it can read the project names and review counts its paired
team shares (§7.49.152, §7.49.153). Everything else one hub does changes state here — assigning a
review, deciding one, escalating one, moving a job, evicting a machine, approving a persistence
change — and none of those has an owner across the boundary.

The Phase 13 row named this as "a decision and not a task", and it is right: the question is not
whether the code is hard but **which installation's approval counts, and who is answerable for it**.

## Decision

**A peer may not change any state in this installation.** The operations are refused by name and by
reason, in the same shape as the read refusals (§7.49.185): `200 {refused: "…"}` after the signature
verifies, because the message was authentic and the answer is no.

The refused operations, and why:

- **review.assign** — an assignment is a claim that a particular member of this team will do the
  work. A peer cannot know who is available here, and this installation cannot ask a member to
  answer for a request another installation made.
- **review.decide** — an approval is signed evidence. A decision made across the boundary would be
  evidence signed by this installation for a reviewer it never had, which is the one thing the
  evidence chain exists to prevent.
- **review.escalate** — escalation names the next role and then the owner. Both are people here.
- **job.cancel** — a peer that can cancel work here can stop a job a member started, and the audit
  row would name a peer where it must name a person.
- **machine.evict** — eviction closes a session and settles its jobs; a paired installation is not a
  party to the relationship between this hub and its own machines.
- **persist.approve** — an approved persistence change is bound to a live hash and a single use. A
  peer that could approve one could pin content on a host it does not administer.

**Why not allow the narrow ones.** `job.cancel` is the tempting case: the peer asked for the work, so
cancelling its own request sounds reasonable. It is not, in this design, because a job here runs
under this installation's policy and its approval may name a member; allowing the requester to end it
would let the peer decide when a person's approved action stops being supervised. If a future version
wants it, the shape is a *withdrawal* the peer sends, which this installation's dispatcher treats as a
request and a member can refuse — a different operation with its own row.

**What a peer may still do.** Ask, read, and answer: `ping`, `status`, `team.projects`,
`team.reviews`, `job.run` (R0/R1 only, under this installation's policy), and `job.result`.

## Consequences

- The federation surface is one-directional in authority: a peer may ask this installation to do
  work under the policy it already applies, and may read what a team shares; it may not decide
  anything here.
- The audit chain names a person for every state change, because no path exists where it would
  otherwise name a peer. That is the property the threat model's attribution row needs.
- An operator of a second installation that wants more has to ask for it explicitly, per operation,
  with an ADR that answers "who is answerable" first. That is the cost, and it is the point.

## Alternatives considered

- **Allow every operation and attribute it to the peer row.** Rejected: a review decision signed by
  this installation for a reviewer it never had is a false evidence item, and the evidence chain is
  what makes an approval mean something.
- **Allow `job.cancel` for the peer's own job.** Rejected above; the withdrawal shape is the future
  path.
- **Allow nothing and answer `400`, as an unknown kind.** Rejected: a peer that implements the
  federation protocol correctly would read that as a version mismatch and retry.

## References

- Plan [§7.49.189](../plan/implementation-plan.md)
- [ADR 0005](0005-federated-teams-v2.md), [§7.45](../plan/implementation-plan.md)
- `crates/hub/src/federation.rs`, `crates/hub/src/api.rs`
