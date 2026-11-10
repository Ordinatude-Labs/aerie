# 0035: The content of a protected file is read where the file is, and never sent

Status: accepted. Closes the open exposure question the Phase 4 persistence row named.

Parent: [docs/README.md](../README.md).

## Context

The persistence guard keeps a copy of each protected path and puts it back when it changes
(ADR 0018). An approved change makes the live content the new baseline. To decide, the approver has
to know what changed — and for two increments the answer was a *summary*: the count of added and
removed lines, the class of each (code, comment, string, blank), the size of each side, and a
`truncated` flag. It holds no line of the file.

That was not an oversight. Sending the content would make the hub, and therefore the audit chain and
whatever reads it, a place where the contents of an `authorized_keys`, an `sshd_config`, or a
`.env` file accumulate. The summary was built to avoid that, and the row stayed `partial` because
the honest statement was "a summary is not the content, and nobody has decided whether the content
may travel".

The window is a second reason to decide now. The desktop surface shows what the hub answered, so
anything the hub holds becomes something a process on the hub's machine can draw.

## Decision

**The content is read on the machine that holds the file, and it never travels.**

- `aerie-agent persist diff <path>` prints the change with its lines: each removed line prefixed
  `-`, each added line `+`, in baseline order then live order, and nothing else. The path must be
  in the baseline; a path that is not protected is refused, so a typo cannot read an arbitrary file.
- Every line goes through the redactor before it is printed. Redaction is a net and not a
  permission: it replaces the credential shapes the project knows, and it does not make the output
  safe to publish.
- The diff is bounded at 16 KiB. Past that it stops and says it stopped. A side that is not UTF-8,
  a side over 64 KiB, or a file that is gone has no diff — the same conditions under which the
  summary reports `truncated`, so the pair is consistent.
- The report the agent sends to the hub is unchanged: hashes, counts, classes, sizes, and no
  content. The hub's `persist list` and `persist approve` are unchanged. There is no route, no
  command, and no frame that carries a protected file's content to the hub.
- The diff is a line *multiset*, like the counts: a changed line appears once as `-` and once as
  `+`, grouped rather than interleaved. It says what changed, not where. A positional diff would
  read better and would be the next increment if an approver asks for it; it does not change what
  may travel.

## Consequences

- An approver who is on the machine can read the change before approving it, which is what ADR 0018
  needed and what the summary could not give.
- An approver who is remote sees the summary and must decide without the lines, or ask someone at
  the machine. That is a real limitation and it is the price of the rule. The alternative — content
  in the hub — would put every protected file's contents into the one place the guard exists to keep
  them out of.
- Nothing new is stored. The diff is printed and forgotten: it is not written to the audit chain, not
  put in a report, and not cached. A person cannot ask the hub for yesterday's diff.
- Redaction can miss a shape, and the diff is more likely to contain one than the summary ever was,
  because it is the file. The command prints to the terminal the operator already used to run
  `persist approve`, which is the same trust boundary as `cat` on that host.
- The guard's own controls are unchanged: the baseline copy is `0600`, the revert is per path, and
  the approval is a single-use grant bound to the live hash.

## Note, 2026-11-10: where the old content lives

This decision answered one direction — reading a file's lines to decide — and left the other open:
when an approval replaces the baseline copy, where is the *old* content allowed to live? Plan
§7.49.293 and issue #43 needed that answered before a rollback could be built, because a rollback
restores exactly the content this decision kept out of the hub.

**The old content lives beside the file, and it never travels either.** An approval or a rollback
keeps the baseline copy it replaces as `<data-dir>/persist-history/<sha256>`, mode `0600`, with a
list in `persist-history.json` that names the hash, the time, and the approval that replaced it. It
is the same file, in the same directory tree, under the same mode as the baseline copy the guard
already held: keeping it is not a new place for the content to be, it is the copy the guard already
had, retained instead of overwritten.

**What travels is the hash and the approval, and that is the same test as the diff.** The agent
reports each kept version in `persist.status` (protocol 2.5) and the hub indexes it in
`persist_versions` — machine, path, hash, time, approval, and no content column. The window draws
that index, which is what makes a rollback one click: it names the version and the exact command,
and the command issues the grant. A table holding a protected file's text would have made the hub,
its backups, and everything that reads the audit chain a home for every `authorized_keys` and
`sshd_config` — the accumulation the guard exists to prevent — and the single sentence "the content
does not travel" is worth more than the code a stored copy would have saved.

**A kept history is a history only if it can be trusted.** The copy is content-addressed, and a
rollback re-hashes the bytes and refuses one that does not hash to the version it is filed under.
Otherwise the history would be a file an attacker with the agent's own write access could edit to
have a signed grant write chosen content over a live file.

**Retention, and the one version it may not take.** `persist.history_keep` (default 10, floor 1)
drops the oldest versions beyond the limit. The *newest* previous copy — the one the next rollback
needs — is never dropped, at any setting: a retention rule that removed the only rollback point
would be worse than no retention. The limit is set on the machine and nowhere else; the hub has no
copy and cannot lower it.

**Rollback is authorised by the grant this decision's sibling already defined.** A rollback restores
content whose SHA-256 the owner signs, through the same single-use Ed25519 grant as an approval
(ADR 0018) and the same `persist_argv(path, hash)` action space. The privilege is identical — that
content may become the protected content of that path — so a second grant kind would be a second
verifier for one decision and would add no safety. The agent decides that the bytes come from its
kept copy instead of the live file; the signature and the hash check are the same.

## Alternatives considered

- **Send the content to the hub, with the summary.** Rejected: it is the accumulation the guard
  exists to prevent, and it would make the audit chain and the window a reader of every protected
  file.
- **Send a redacted diff to the hub.** Rejected for the same reason with a smaller number: redaction
  is a net, so a miss becomes a stored secret rather than a displayed one.
- **Store the diff in the audit chain, hashed.** Rejected: a hash of a diff is a verifier for a
  guess, and the summary's counts already give the audit a shape to compare.
- **Do nothing and keep the row `partial`.** Rejected only because the decision is now taken; the
  gap was in the record, not in the code, and leaving it open invited a later increment to decide it
  by accident.

## References

- [ADR 0018](0018-persistence-approval-by-hash.md) — an approved persistence change is bound to the hash
- Plan [§7.49.224](../plan/implementation-plan.md#749224-the-diff-that-could-not-travel)
- [Persistence guard](../security/persistence-guard.md)
- `crates/core/src/persist.rs`, `crates/agent/src/persist.rs`, `crates/agent/src/main.rs`
