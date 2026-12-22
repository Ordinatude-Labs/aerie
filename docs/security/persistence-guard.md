# The persistence guard

Status: current as of 2026-12-22, internal review only; no external review yet.

A persistence file decides what runs later: `authorized_keys`, a shell profile, a
cron entry, a service unit. An intruder who edits one keeps a foothold across a
reboot. The agent keeps a private copy of each protected file and puts the copy
back when the live file no longer matches.

Parent: [docs/README.md](../README.md).
Design source: [7.14 Approved persistence changes](../plan/implementation-plan.md#714-approved-persistence-changes).

## What is built

| Piece | Where |
|---|---|
| The configuration | `persist.paths` in `agent.json`, absolute paths, empty by default |
| The baseline and the copies | `<data-dir>/persist-baseline.json` and `<data-dir>/persist-baseline/<sha256>`, both mode `0600` |
| The check | `crates/agent/src/persist.rs`, `check` |
| When it runs | after every job the agent finishes, and on demand |
| The commands | `aerie-agent persist baseline`, `persist check`, `persist status`, `persist diff`, `persist history`; `aerie-hub persist list`, `grants`, `approve`, `versions`, `rollback` |
| The kept history | the baselines a change replaced: `<data-dir>/persist-history/<sha256>` and `persist-history.json`, both mode `0600`, pruned by `persist.history_keep` (default 10, floor 1) |
| The audit row | `persist.reverted`, with the path, the expected hash, the found hash, whether the revert worked, and why not; `persist.approved` adds the approval identifier and the change summary; `persist.rolled_back` adds the approval, the restored version, and the version it replaced; the hub's `persist.rollback_issued` carries the reason |
| The change summary | `aerie_core::persist::Summary`: added and removed line counts, the class of each changed line, and the size of each side, with no line text |

## How a check decides

1. Read the baseline. No baseline means nothing is protected and nothing is
   touched.
2. For each entry, hash the live file.
3. A hash that matches is left alone, and the file is not rewritten, so the
   mtime does not change.
4. A hash that differs, or a file that is gone, is a change. The saved copy is
   written back through the locked atomic write that the file tool uses, so a
   reader never sees a half-restored file.
5. Every change writes one audit row, including a change that could not be
   restored — which is the row an operator most needs.

A baseline that names a copy that cannot be read is an error, not a silent
success. A baseline without its copy cannot restore anything, and pretending
otherwise is how a guard becomes decoration.

## An approved change

The guard would revert a legitimate edit forever without an approval path.
[ADR 0018](../decisions/0018-persistence-approval-by-hash.md) decides the path, and it is
built:

1. The agent reports each protected file that differs, with its baseline hash, its live
   hash, and a bounded summary of the change, when it connects and once a minute after.
   `aerie-hub persist list --machine` shows the report, so a pending change is visible
   without logging into the machine.
2. `aerie-hub persist approve --machine <machine> --path <path>` issues the ordinary signed
   approval for that path and that hash. Without `--hash` it uses the hash from the last
   report, which must be less than five minutes old, because the file could have changed
   since.
3. The agent picks the grant up on its next report, verifies the signature against the key it
   pinned at enrolment, checks the machine and the expiry, and checks its own ledger of spent
   approvals.
4. A verified grant that names a change's live hash makes that content the new baseline and
   copy, and writes `persist.approved` with the path, the hashes, and the approval identifier.
5. Every other change is put back. A grant that does not match is kept until it expires, so a
   file that somebody restores still matches the grant it was approved for.

The grant is single use and expires with every other approval. A file that changes again
after approval is a new change and needs a new grant; there is no standing allowlist in 1.0.

## Rolling an approved change back

An approval replaces the baseline, so the content it replaced is kept rather than overwritten
(plan §7.49.293). Both an approval and a rollback file the entry they are about to replace as
`<data-dir>/persist-history/<sha256>`, mode `0600`, and append the hash, the time, and the
approval that replaced it to `persist-history.json`. `aerie-agent persist baseline` files the
same way and records `baseline`, because nobody signed it.

`persist.history_keep` (default 10, floor 1) is the retention rule. It drops the oldest versions
of each path beyond the limit and deletes a copy no record names any more. It never drops the
newest previous copy at any setting — that is the one a rollback restores — so a limit of `0`
still keeps one. The value is the machine owner's own config; the hub has no copy and cannot
lower it.

`aerie-hub persist versions --machine <id> [--path <path>]` lists what the hub heard, and
`aerie-hub persist rollback --machine <id> --path <path> --version <sha256> --reason <why>`
puts one back:

- a version the hub never heard of is refused before a grant exists, because there is nothing
  to restore (and a change that was never approved replaced no baseline, so the guard refuses
  the change itself);
- the grant is the same signed single-use grant an approval takes, for
  `persist_argv(path, version)`: the authorization is "content with this hash may become the
  protected content of this path", and the agent only decides that the bytes come from the kept
  copy rather than the live file. There is no second grant kind;
- the agent re-hashes the kept copy and refuses one that does not hash to the version it is
  filed under, writes the file through the locked atomic write, and keeps the baseline it
  replaced, so a rollback can be rolled back;
- the hub writes `persist.rollback_issued` with the path, the version, the approval, and the
  reason, and the agent writes `persist.rolled_back` with the path, the approval, the restored
  version, and the replaced version. Neither row holds a line of either file;
- a refused rollback is logged and the grant is left to expire: it does not stop the guard, and
  the baseline is untouched.

The Security surface lists each kept version with the exact command. It has no rollback button,
and that is the decision rather than an omission: the admin surface is read-only, an approval is
a person's act with a signed grant, and a window is the easiest thing in this system to leave
open.

## What the approver sees

The report carries hashes and a summary, and never bytes. The summary is the middle ground
between a hash and a diff:

- the number of added and removed lines, and the size of each side;
- the class of each changed line: `code`, `comment`, `string`, or `blank`;
- `comment` means the first non-blank character is `#` or `;`;
- `string` means the line ends inside a quoted region, so the change is inside a string;
- `blank` means the line holds whitespace only;
- `truncated` is set, and every count is zero, when a side is larger than 64 KiB or is not
  UTF-8.

The counts are multiset counts, not a positional diff. A line that changed from one value to
another is one added line and one removed line. A two-line change reads as `+2 -2 lines`, not
as `2 lines changed`.

The summary holds no line of any file. `aerie-agent` writes it into `persist.approved`, the
hub stores it in `persist_pending.summary` as JSON, and one test asserts that the summary and
the audit row do not contain the key that the change adds.

A remote approver still cannot see the content, and that is now a decision rather than a gap
([ADR 0035](../decisions/0035-the-content-of-a-protected-file-is-read-where-the-file-is.md)).
A summary tells an approver that one code line was added to `authorized_keys`, and not which
key; the lines are read where the file is, with

```
aerie-agent persist diff /home/owner/.ssh/authorized_keys
```

which prints each removed line as `-` and each added line as `+`, redacted and bounded at
16 KiB, and refuses a path the baseline does not list. The content is never sent: the report
the hub holds is hashes and the summary, and no route, command, or frame carries a protected
file's bytes to the hub. So an approver who is not at the machine decides from the shape and
asks someone who is, or does not approve.

The class is also a hint and not a parser: the scan reads one line at a time, so a quoted
region that starts on one line and ends on the next is reported as `string` only on the line
where the quote opens.

## What it does not do

- **It polls instead of watching the directory.** There is no inotify dependency in this
  workspace, so the check runs on a timer: every `persist.interval_secs` (default 5) while
  the agent serves, after each job, and on demand. A change survives at most one interval,
  one job, or one command — usually seconds, but not the instant of the write, so a fast
  attacker can act and finish inside the window. The timer catches a change that outlives
  it; it is not a prevention. This page states the window rather than implying a watch.
- **It approves a hash and a shape, not content.** An approver sees the path, the hashes,
  and the summary, and never a line of the file.
- **It cannot stop a change while a job runs.** The revert is after the fact. A
  job that needs to write a persistence file is refused by the policy engine
  first (`fs.persist.manage` is off by default and the path is R3), so this is a
  second line and not the first.
- **It does not survive a determined root.** A process that can write the file can
  also write the baseline and its copies. The guard detects an edit by something
  that is not the agent; it is not a defence against the agent's own user being
  compromised. The baseline, its copies, and the kept history all sit on the same disk as
  the file, and a root that can write the file can write them.
- **It does not cover Windows.** The module is built on Unix only, because the
  mode bits and the locking are Unix.

## Enabling it

```json
{
  "persist": {
    "paths": ["/home/owner/.ssh/authorized_keys", "/home/owner/.bashrc"]
  }
}
```

```console
$ aerie-agent --config /etc/aerie/agent.json persist baseline
9f2c…  /home/owner/.ssh/authorized_keys
41ab…  /home/owner/.bashrc
```

Then a change shows up as:

```console
$ aerie-agent --config /etc/aerie/agent.json persist check
/home/owner/.bashrc  reverted  the file matches the baseline again
```

`persist check` exits non-zero when a change could not be restored. A change that a grant
covered prints as `approved` with the approval identifier, and the file keeps its new content.

`persist status` prints the watch interval first, then the baseline, so the answer to "is the
watch on" is one line.

To approve a change:

```console
$ aerie-hub persist list --machine <machine>
/home/owner/.bashrc  41ab…  9f2c…  +2 -1 lines (added: 2 code; removed: 1 code), 812 -> 861 bytes  reported 12 s ago
$ aerie-hub persist approve --machine <machine> --path /home/owner/.bashrc
3f9c2f1e-…
the agent picks this up on its next report, within a minute; it makes the live content the
baseline and records persist.approved
```
