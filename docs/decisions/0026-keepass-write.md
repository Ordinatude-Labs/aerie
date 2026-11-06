# 0026: A KeePass write is an explicit command, and a concurrent write is refused

Status: accepted (Phase 4), with one limit. The write is not implemented: the crate set has no
KDBX writer, and this record does not authorize a hand-written one.

Parent: [docs/README.md](../README.md).

## Context

[ADR 0016](0016-secret-provider-interface.md) put KeePass second in the backend order and said
"read-only KDBX 4 in process". It decided how a value leaves a database. It did not decide how a
value enters one. The Phase 4 row names three open questions: the group a new entry goes in, what
happens when two writers meet, and what the audit row holds.

The read path is a parser in `crates/hub/src/keepass.rs`. It decrypts the header, derives the
master key, decrypts the payload, and walks the XML tree. It never produces a file. The workspace
does not depend on a `keepass` crate or on any other KDBX library. The dependencies that make the
read possible — `aes`, `cbc`, `argon2`, `flate2`, `chacha20`, `sha2`, `zeroize` — are primitives,
not a KDBX implementation.

A KDBX save is not a patch to a row. It rewrites the whole file: new header blocks, a new master
seed and IV, a re-derived key, a new payload HMAC, a new inner random stream, a new XML document,
and a new compression step. Two writers that each hold a copy of the plaintext therefore cannot
merge their changes. The last save wins, and the other change is gone.

A secret also needs a rule for the value itself. The value must not appear in an argument vector,
an environment, a URL, `/proc`, a log line, or an audit row. That is the failure the feature exists
to prevent (ADR 0016).

## Decision

**A write is an explicit command, never a resolver call.**

```
aerie-hub secret write <provider> <path> --value-stdin [--group <path>]
```

- The value arrives on standard input and only on standard input. It is never an argument, never a
  variable, and never a file name. The command prints the entry path and the byte count.
- `<path>` keeps the read form, `<group…>/<entry>#<field>`. A write therefore names the field as a
  resolve does: `secret://<provider>/apps/db-password#Password` becomes
  `aerie-hub secret write <provider> apps/db-password#Password --value-stdin`.
- **The group is the entry's existing group.** An entry that exists is changed where it is. A new
  entry needs `--group <path>`. The command refuses a new entry without it. A group guessed from
  the reference would put a credential where the owner did not look, so the command does not guess.
- **The write takes a `0600` lock file beside the database and refuses when another writer holds
  it.** The lock is taken before the database is read, because the file hash "before" must describe
  the file the write is based on.
- **A concurrent write is refused, never merged**, because a KDBX save rewrites the whole file. The
  refusal names the lock path and says a writer holds it. It is not a retry loop and it is not a
  merge.
- **The new file is written atomically.** The command writes a temporary file in the database's
  directory with mode `0600`, flushes it, and renames it over the database. A reader therefore sees
  the old file or the new one, never a partial one. The database is `0600` after a write.
- **The audit row is `secret.written`.** It holds the provider name, the entry path, the group, the
  number of bytes written, the SHA-256 of the file before the write, and the SHA-256 of the file
  after it. It never holds the value, and it never holds a hash of the value.
- **The target must be inside the provider's allowlist.** The check is the rule `resolve` uses, and
  it runs before the database is opened. A target outside the allowlist is refused by name.
- **A database the hub opens read-only by configuration is refused.** The write names the setting
  and stops. A write never turns a read-only setting into a writable one.
- **The write is not on `SecretProvider`.** The trait keeps four methods, and none of them takes a
  value. A job, the injector, a model tool, and the HTTP admin surface have no path to a write. The
  operation is a separate function in the backend module and a separate command.

## Consequences

- **The write is not implemented.** The crate set cannot write KDBX. `crates/hub/src/keepass.rs` is
  a hand-written reader, and no KDBX-writing library is a dependency of this workspace. A writer
  would be a new implementation of the encryption format — the header, the outer cipher, the payload
  HMAC, the inner random stream, the XML document, and the compression — and that is a decision and
  a review of its own. This record does not authorize it. `aerie-hub secret write` does not exist,
  and the Phase 4 row stays `partial` with this sentence.
- The read path is unchanged. A resolve still takes no value, and no existing control is weakened by
  a command that is absent.
- The file hashes give the audit a way to prove that a file changed without a second read and
  without the value. An operator can compare the hash in the row with a hash of a backup.
- The lock is advisory and only this hub honours it. KeePassXC and other KeePass tools do not take
  it, so an open editor is a concurrent writer the hub cannot see. The atomic rename limits the
  damage to a lost change, not a corrupt file, but the hub cannot refuse what it cannot detect.
- A future writer must implement the rules above. A writer that merges, guesses a group, puts the
  value in an argument, or writes `secret.written` without both hashes contradicts this record.

## Alternatives considered

- **A write through `resolve`, or a `resolve` that takes a value.** Rejected: `resolve` is called by
  the injector, by jobs, and by a model tool. A write must be a person's explicit command.
- **Derive the group from the reference and create the entry there.** Rejected: a typo in a path
  would store a credential in a group nobody looks at, and the owner would learn about it only when
  the credential was missing.
- **Merge two concurrent writes, or let the last writer win.** Rejected: a KDBX save replaces the
  whole file, so a merge would have to be a three-way merge of the XML tree. That is more code than
  the write itself and it can still choose a wrong value.
- **Lock the database file with `flock` instead of a separate file.** Rejected: the atomic rename
  replaces the inode, so a lock on the old inode does not stop a writer that opens the new one.
- **Add a KDBX-writing crate.** Not rejected on merit, but out of scope here: it is a new dependency
  and a new encryption path, so it needs its own decision.
- **Shell out to `keepassxc-cli`.** Rejected by [ADR 0016](0016-secret-provider-interface.md): a
  value in an argument vector or a child environment is the failure this feature prevents.

## References

- [ADR 0016](0016-secret-provider-interface.md) — secret providers are one interface with several
  backends
- [Plan 7.21 Human-in-the-loop secret requests](../plan/implementation-plan.md#721-human-in-the-loop-secret-requests)
- Plan [§7.49.118](../plan/implementation-plan.md) and
  [§7.49.120](../plan/implementation-plan.md)
- [Secrets](../components/secrets.md)
- `crates/hub/src/keepass.rs`
