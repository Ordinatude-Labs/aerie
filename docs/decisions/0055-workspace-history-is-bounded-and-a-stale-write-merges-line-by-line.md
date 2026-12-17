# 0055: Workspace history is bounded, and a stale write merges line by line

Status: accepted. Built in §7.49.326 and §7.49.327. The refusal of an intra-line merge below is
superseded by [ADR 0068](0068-a-conflicting-line-merges-by-character.md).

Parent: [docs/README.md](../README.md).

## Context

A squad's shared workspace records every write as an immutable version: the whole text, its SHA-256,
the line diff from the version before, the author, and the time. Two sentences in the module did not
age well.

**"No version row is ever deleted."** That made `workspace_versions` grow without a bound on a busy
squad. A record that grows forever is a disk filled with history nobody reads, and the only prune
that existed was a ttl sweep no workspace called.

**"A stale write is refused."** That protected an update but also forced a squad to serialise edits
it could have merged. If two bots changed different lines of one file, the second writer was refused
even though nothing it touched had changed.

The workspace already had the pieces a merge needs: a whole-text version per write, a hash on every
write, a hand-written line diff, and an expected-hash argument on `workspace_write`. The decision is
how to use them without turning a merge into a silent overwrite.

## Decision

**Keep the newest 100 versions per file, never the newest.** `squad_workspace::retain` reads each
`(squad, path)` pair's newest version and deletes rows at or below `newest - KEEP_VERSIONS`
(`KEEP_VERSIONS = 100`). The newest version is always kept, so a file always has its current text
and the version before it. The serving hub calls `retain` on its minute, beside the memory and
mailbox sweeps, so retention needs no command. A row is still never updated; retention is the one
operation that removes history, and it removes only the oldest rows beyond the window.

**A merge is line-based and three-way.** `merge_text(base, ours, theirs)` runs the module's own
Myers diff from the base to each side, groups each side's changed operations into hunks over the
base's line indices, and applies disjoint hunks. The same range with the same replacement is one
change; the same range with different text is a conflict. An insertion strictly inside another
side's replaced range is a conflict; an insertion at its boundary is not. The result is assembled
from the base in one pass, so no line is dropped.

**A conflicting line is refused, and nothing is written.** The refusal names the base line. A merge
is offered only through `workspace_write` with `merge: true` and `expect`: the base is the version
the caller read, named by its hash. `write_merged` reads that base, merges `ours` with the current
text, and then writes through `write` under the **current** hash. A third writer between the merge
and the write is still refused, so the merge is not a way to overwrite newer text.

**A merge inside one line is not attempted.** Two edits to different parts of one line are an
overlap, not a merge. Guessing inside a line is how characters disappear without a conflict being
reported.

## Consequences

- A squad's history is a recent record, not an archive. The bound is per file, so one busy file
  cannot evict another file's versions.
- Two bots can edit one file concurrently when their changes are disjoint, and the conflict case
  still names the line and writes no partial file.
- The current hash is read again at write time, so the merge closes the stale-write hole rather than
  reopening it under a different name.
- The diff and merge share one line model: both use the module's Myers diff, so a hunk the history
  draws and a hunk the merge resolves cannot disagree about what changed.
- A very large change still prints as a block replacement past `DIFF_LINES`, and a merge over such a
  change is correspondingly coarse; correctness is kept, minimality is not promised.

## Alternatives considered

- **Keep every version.** Rejected as the default: an unbounded history is a disk that fills with
  rows nobody reads, and a workspace should not need an operator to notice. A future export can copy
  history before the window closes; the store does not carry it forever for that.
- **Keep the newest by time rather than by version number.** Rejected: versions are already
  one-based and increasing per file, and a deletion rule that reads wall-clock time could keep a
  different set under a clock change.
- **Merge whole files or refuse every stale write.** Rejected: the first is a silent loss of one
  side, the second is the serialisation the merge exists to remove.
- **Merge inside a line with a character diff.** Rejected for this build: it needs a second diff
  model and a decision for every ambiguous overlap. Line-level is the honest boundary.
- **Let a merge skip the expected hash.** Rejected: without a base there is nothing to merge against,
  and the current hash is what stops a third writer.

## References

- [7.15 Squads, bots, and the board](../plan/implementation-plan.md)
- [§7.49.326 A workspace history has a bound](../plan/implementation-plan.md#749326-a-workspace-history-has-a-bound)
- [§7.49.327 A stale write merges the lines it did not share](../plan/implementation-plan.md#749327-a-stale-write-merges-the-lines-it-did-not-share)
- `crates/store/src/squad_workspace.rs` (`KEEP_VERSIONS`, `retain`, `merge_text`, `write_merged`)
- `crates/hub/src/deferred.rs` (the serving hub's minute calls `retain`)
- `crates/hub/src/tools.rs` (`workspace_write` with `merge: true`)
- [operations/workspace.md](../operations/workspace.md)
- [ADR 0053: a supervisor assigns work, and it never approves](0053-a-supervisor-assigns-it-never-approves.md)
