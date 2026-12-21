# 0068: A conflicting line merges by character when the edits do not overlap

Status: accepted. Built in §7.49.327. Supersedes the refusal of an intra-line merge in
[ADR 0055](0055-workspace-history-is-bounded-and-a-stale-write-merges-line-by-line.md).

Parent: [docs/README.md](../README.md).

## Context

ADR 0055 made a stale workspace write merge line by line. Two bots editing different lines merged;
two edits on the same line were always refused because the line was the merge unit. That protected
text but forced a squad to serialise edits that touched different parts of one line.

The module already has a three-way merge algorithm over a token sequence: a Myers diff from the base
to each side, changed ranges grouped into hunks, disjoint hunks accepted, overlapping or differing
hunks refused, and the result assembled from the base in one pass. Applying the same rule to the
characters of one line is the narrow extension ADR 0055 left out.

## Decision

**A line both sides changed is merged at character level when both hunks replace the same base line
range by the same number of lines.** Each line in that range is merged with `merge_line(base, ours,
theirs)` using the same three-way hunk rules as the line merge:

- A side that did not change the line adopts the other side.
- Identical changes on both sides are one change.
- Disjoint character hunks all apply.
- Overlapping character changes, and two different insertions at the same position, are a conflict.
- A hunk whose line count differs from the base range remains a line-level conflict; the merge does
  not guess where lines should be inserted or removed.

A conflict still names the base line and writes nothing. The character merge uses Unicode scalar
values and preserves terminators exactly, so CRLF and a missing final newline remain unchanged.

## Consequences

- Two bots can edit different words of one line and merge, while two edits to the same characters
  are refused with the line number.
- The line level stays the outer rule; a conflict is attempted inside a line only when both sides
  replace the same base range with the same number of lines.
- The refusal message and the `write_merged` current-hash rule are unchanged, so a third writer is
  still refused.
- The module has one merge concept in two granularities: line hunks and character hunks over the same
  Myers diff and overlap rules.

## Alternatives considered

- **Keep intra-line edits a conflict.** Rejected as the remaining gap after ADR 0055: it is safe,
  but forces serialisation for disjoint edits inside one sentence.
- **Use a word diff only.** Rejected: a word is not a fixed unit across languages and punctuation,
  and two edits to one word would still conflict. Character granularity is smaller and needs no
  tokenizer.
- **Normalise line endings or Unicode before merging.** Rejected: a merge that changes bytes nobody
  edited is a silent edit. The merge compares the exact text it was given.

## References

- [ADR 0055: workspace history is bounded, and a stale write merges line by line](0055-workspace-history-is-bounded-and-a-stale-write-merges-line-by-line.md)
- `crates/store/src/squad_workspace.rs` (`merge_text`, `merge_line`, `char_hunks`, `write_merged`)
- `docs/operations/workspace.md`
