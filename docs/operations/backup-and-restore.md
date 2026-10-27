# Backup and restore

Status: implemented for a single-hub SQLite store. The copy is consistent, verified, encrypted under a key wrapped by the master key, and signed. An off-host target is still the operator's job.

A backup is a copy of the database that opens, whose migrations match, and whose
audit chain verifies. A backup that cannot be read is not a backup, so the
command checks the copy before it reports success.

Parent: [docs/README.md](../README.md).

## Design source

- [7.34 Fleet operations: emergency stop, backup, and high availability](../plan/implementation-plan.md#734-fleet-operations-emergency-stop-backup-and-high-availability)

## Write a backup

```sh
aerie-hub backup --to /var/backups/aerie/aerie-2026-10-26.db
```

The command prints one line and exits 0:

```text
/var/backups/aerie/aerie-2026-10-26.db: 8 migrations, 12 audit rows, 3 machines, 40 jobs, 245760 bytes
```

`--json` prints the same facts as an object, for a timer that keeps records.

Three rules hold:

- The copy comes from one read transaction (`VACUUM INTO`), so the hub keeps
  running and the file is not torn.
- The copy is never written over an existing file. A backup that silently
  replaces the previous one is how an operator loses both.
- The copy is mode `0600`. It carries the machine names, the job argument
  vectors, and the encrypted secrets.

The command records the path and the time in the store, and writes a
`backup.written` audit event. `aerie-hub doctor` reads that record: it warns when
no backup has succeeded, it warns when the last one is more than seven days old,
and it fails when the recorded file is not on disk. The last one is a failure and
not a warning, because the record says the fleet is covered and the file says
otherwise.

## Encryption and signature

`backup --to <file>` writes `<file>.enc` and `<file>.sig` and removes the
plaintext snapshot. The ciphertext is AES-256-GCM under a per-backup key that the
master key wraps. The signature is Ed25519 over the header, with the key you pass
with `--signing-key`; a key file that another user can read is refused.

```sh
# The command appends .enc and .sig, so the argument is a base name.
aerie-hub backup --to /var/backups/aerie/2026-10-26.db --signing-key /root/release.key
# Result: 2026-10-26.db.enc and 2026-10-26.db.sig
aerie-hub restore --from /var/backups/aerie/2026-10-26.db.enc \
  --to /var/lib/aerie/aerie.db --signing-key /root/release.pub
```

`restore` checks the ciphertext hash, then the signature, then decrypts, then
verifies the audit chain of the restored copy. A failure at any step deletes the
partial file and stops. The restore is recorded, and the doctor passes the
`backup` check only when a drill succeeded within thirty days.

## What the copy does not hold

The master key. `master.key` stays in the data directory, and a copy of it in the
same place as the ciphertext would protect nothing. Back the key up separately,
with the recovery key that the installer printed, and keep both offline.

## Restore

1. Stop the hub: `systemctl stop aerie-hub`.
2. Keep the broken directory, so a restore that makes things worse can be
   undone: `mv /var/lib/aerie /var/lib/aerie.broken`.
3. Create the directory with mode `0700` and put the copy in it as `aerie.db`:
   `install -m 600 -o aerie -g aerie /var/backups/aerie/aerie-2026-10-26.db /var/lib/aerie/aerie.db`.
4. Put `master.key` back. The secrets in the copy are useless without it.
5. Start the hub and run `aerie-hub doctor`. It must report `0 failed`, and the
   audit chain must verify.
6. Run `aerie-hub machine list`. A machine that enrolled after the backup is
   gone from the copy, and it must enrol again with a fresh token.

## Drill result

`scripts/drill.sh` runs this sequence from a temporary directory and is part of
`scripts/check.sh`, so the drill happens on every gate run and not only when
someone remembers. It populates a store, backs it up, restores the copy, opens
it, checks the task count and the signed criteria set, and verifies the audit
chain. It exits non-zero and names the step that failed.

Status: run on 2026-10-26 on this host, against a populated store.

| Step | Result |
|---|---|
| Population | 41 tasks, one signed criteria set, 85 audit rows, 598 KB of database |
| Backup | 783 ms; the summary reports the audit head, the row count, the schema version, and the signature path |
| Restore | 602 ms into a new file, with the same audit head and row count as the backup |
| Use | the restored copy opened, listed all 41 tasks, and showed the signed criteria set with the same hash and signer |
| Audit chain | verified in the restored copy, 86 rows, one row more than the backup because the restore records itself |
| Recovery point | the audit head of the backup, which is the last committed transaction before the copy |
| Recovery time | under two seconds of command time on a store of this size, plus the operator's steps to stop and move directories |

The numbers describe one small store. A store with a million audit rows will not
restore in 602 ms, and the drill should be repeated at the size the owner expects
before a release claims a recovery time.

## Not implemented yet

- An off-host target. The command writes a local file; a timer and `rsync`,
  `restic`, or a bucket copy is the operator's job today.
- A scheduled job in the hub. A systemd timer is the current answer.
- A drill at the size the owner expects. `scripts/drill.sh` proves the path works
  on a small store; a million-row restore has not been measured.
- A scheduled drill against the live hub. The doctor reads a recorded drill, and
  the record comes from a real restore, so a hub that never restores never has
  one. `scripts/drill.sh` runs against a temporary store and deliberately does
  not touch an installation.
- High availability, which changes the copy strategy because the database is no
  longer the only copy of the truth.
