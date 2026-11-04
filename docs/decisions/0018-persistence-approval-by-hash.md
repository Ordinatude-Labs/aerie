# 0018: An approved persistence change is a single-use approval bound to the hash

Status: accepted (Phase 4), built in §7.49.162. The approver sees the path and the hash and
not the content; the diff named above is not built, because the agent's report carries hashes
and not bytes.

Parent: [docs/README.md](../README.md).

## Context

The persistence guard keeps a private copy of each protected file and restores it when the
live file differs. That protects against an intruder who edits `authorized_keys`, and it also
makes a legitimate edit impossible: the agent reverts every change, so the owner cannot add a
key through the product. A guard with no approved-change path is safe and unusable, and an
unusable control is one the owner turns off.

The plan lists approved persistence changes as a Phase 4 package: diff review, backup,
validation, and one-click revert. It does not say how an approval is bound to the change.

## Decision

A persistence change is approved **by hash, once**:

- `aerie-agent persist status` shows each protected file whose live hash differs, with the
  diff against the baseline.
- `aerie-hub persist approve <machine> <path>` reads the live file's hash, shows the diff and
  the exact hash, and issues the existing per-action approval grant for an R2 action.
- The agent reverts a changed file unless it holds an unspent grant that names **that path and
  that live hash**. The grant is single-use and expires on the same schedule as any other.
- On use, the agent writes a new baseline and copy for that path, so the approved content
  becomes the protected content, and records `persist.approved` with the path, the hash, and
  the approval identifier.
- A file that changes again after approval is a new change and needs a new grant. There is no
  standing allowlist in 1.0.

## Consequences

- The approval engine, the Ed25519 grant, and the agent's verification path are reused; no new
  approval mechanism is introduced.
- The diff is shown to the approver before the grant exists, so an approval is a decision about
  content and not about a path.
- An approved change stops being a pending change, so the guard does not revert it on the next
  job.
- A standing allowlist is a later decision with its own review; the owner chose to leave it out
  of 1.0.

## Alternatives considered

- **Revert everything; no approval path.** Rejected by the owner: the feature cannot be used
  for its purpose.
- **Approve the path, not the hash.** Rejected: the file could change between approval and use,
  and the approval would cover content nobody reviewed.
- **Standing allowlist per path.** Deferred: it is a permanent bypass that needs its own threat
  model.

## References

- [Plan 7.14 Approved persistence changes](../plan/implementation-plan.md#714-approved-persistence-changes)
- [The persistence guard](../security/persistence-guard.md)
- [Decision 0004](0004-per-action-approval-grants.md)
