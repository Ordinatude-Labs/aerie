# The persistence guard

Status: draft.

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
| The commands | `aerie-agent persist baseline`, `persist check`, `persist status` |
| The audit row | `persist.reverted`, with the path, the expected hash, the found hash, whether the revert worked, and why not |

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

1. The agent reports each protected file that differs, with its baseline hash and its live
   hash, when it connects and once a minute after. `aerie-hub persist list --machine` shows
   the report, so a pending change is visible without logging into the machine.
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

What an approver cannot see is the content. The report carries hashes and not bytes, so an
approval is a decision about a hash; the diff the decision names is not built, and sending the
content to the hub is an exposure decision nobody has taken.

## What it does not do

- **It polls instead of watching the directory.** There is no inotify dependency in this
  workspace, so the check runs on a timer: every `persist.interval_secs` (default 5) while
  the agent serves, after each job, and on demand. A change survives at most one interval,
  one job, or one command — usually seconds, but not the instant of the write, so a fast
  attacker can act and finish inside the window. The timer catches a change that outlives
  it; it is not a prevention. This page states the window rather than implying a watch.
- **It does not approve anything.** There is no approved-change path yet, so
  every change is reverted whether or not somebody meant it. An operator who
  means to change a protected file runs `aerie-agent persist baseline` afterwards,
  which is deliberate and auditable. The approved-change workflow in §7.14 is not
  built.
- **It cannot stop a change while a job runs.** The revert is after the fact. A
  job that needs to write a persistence file is refused by the policy engine
  first (`fs.persist.manage` is off by default and the path is R3), so this is a
  second line and not the first.
- **It does not survive a determined root.** A process that can write the file can
  also write the baseline and its copies. The guard detects an edit by something
  that is not the agent; it is not a defence against the agent's own user being
  compromised, and the copy sits on the same disk as the file.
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
/home/owner/.bashrc  41ab…  9f2c…  reported 12 s ago
$ aerie-hub persist approve --machine <machine> --path /home/owner/.bashrc
3f9c2f1e-…
the agent picks this up on its next report, within a minute; it makes the live content the
baseline and records persist.approved
```
