# 0012: Only the hub holds the approval signing key

Status: accepted, built 2026-10-29. Corrects the implementation of [0004](0004-per-action-approval-grants.md), which said Ed25519 and was built as an HMAC.

Parent: [docs/README.md](../README.md).

## Context

[0004](0004-per-action-approval-grants.md) says a grant is Ed25519-signed. The build
shipped HMAC-SHA256 under a key derived from `master.key`, because that was one function
and two ends that already shared a file.

An HMAC has no public half, so the verifier needs the same secret as the signer. Every
agent that receives approved work therefore holds `master.key`. That file is also the
store key. Measured, not argued (plan row 97): derive the key the way the agent derives
it, sign a grant for a different machine, and the hub's verifier accepts it.

So the build traded away invariant 3 — the agent cannot create an approval — and made one
lost machine the whole fleet. Both costs were paid for a shortcut, not for a property.

## Decision

- The hub generates an Ed25519 key pair and seals the private half with the master key.
- `hub_keys` holds the identifier, the public half, and the retired time of each key. An
  old public half stays until its last grant has expired.
- The welcome carries the public half. The agent pins it at enrolment and verifies with
  it. The agent has no signing capability and no `master.key`.
- The protocol carries the signing key identifier. The version is 2.0 rather than 1.4,
  because replacing the grant payload is not an addition: both sides refuse at the hello
  instead of failing mid-session on a frame neither can parse.
- `aerie-agent check` reports the pinned key and its identifier.
- Revocation is the machine row. Nothing on the host has to be rotated, because nothing on
  the host could sign.

## Consequences

- A stolen machine can act only until its next check-in, 30 seconds at most, and only with
  grants the hub already issued.
- The enrolment step no longer copies a file. No operator is told to put `master.key` on a
  machine they do not fully trust.
- `crates/agent/src/container.rs` keeps its refusal of a working directory that contains
  the data directory, for the data directory's own sake, and no longer needs it to keep the
  signing key out of a mount.
- Key rotation becomes possible, which is what Phase 10 needs.

## Alternatives considered

- **HMAC with a per-agent derivation.** Rejected: the store key would still be on every
  machine, which is the larger half of the finding, and it needs the same enrolment
  plumbing to give each agent a distinct derivation. Half the work for none of the relief.
- **Keep the shared key and document the rule harder.** Rejected: the rule was already
  documented in §7.10, in bold, and it did not stop the build from depending on it. A
  control that is a deployment instruction gets skipped by the first operator in a hurry.

## References

- Plan rows 97 and 98, story [7.49.72](../plan/implementation-plan.md#74972-the-key-every-machine-held)
- [docs/security/approvals.md](../security/approvals.md)
- [docs/security/threat-model.md](../security/threat-model.md), invariant 3
