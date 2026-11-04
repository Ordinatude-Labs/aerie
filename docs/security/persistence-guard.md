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
[ADR 0018](../decisions/0018-persistence-approval-by-hash.md) decides the path:

- `aerie-hub persist approve <machine> <path>` reads the live file's hash, shows the diff and
  the exact hash, and issues the existing R2 approval grant.
- The agent reverts a changed file unless it holds an unspent grant that names that path and
  that live hash. The grant is single-use and expires like any other.
- On use the agent writes a new baseline and copy for that path and audits
  `persist.approved` with the path, the hash, and the approval identifier.
- A file that changes again is a new change and needs a new grant. There is no standing
  allowlist in 1.0.

This is not built: the store has no `persist approve` command, and the check does not consult
a grant.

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

`persist check` exits non-zero when a change could not be restored.
