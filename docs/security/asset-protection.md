# Asset protection and key hierarchy

Status: draft.

This document says how each asset is encrypted, where each key lives, how a key rotates, and what happens when a key is lost.

Parent: [docs/README.md](../README.md).
Design source: [7.46 Asset protection and key hierarchy](../plan/implementation-plan.md#746-asset-protection-and-key-hierarchy).
Code: `crates/store/src/keys.rs`, `crates/store/src/secret_store.rs`.

## Rule set

1. Use few keys, in a strict hierarchy. One key protects one class of data.
2. A key is never stored next to the data it protects.
3. A plaintext key never reaches a log, a backup, a crash dump, or a support bundle.
4. The agent holds no key that opens hub data. The hub holds no key that opens a job environment.
5. A missing key fails closed. There is no plaintext fallback.
6. Every key has an identifier, a purpose, and a state: `active`, `retired`, or `revoked`.

## Hierarchy

```mermaid
flowchart TD
  RK["Recovery key, offline"] --> MK["Master key, 0600 or keystore"]
  MK --> DK["Data key per class, wrapped"]
  DK --> SV["Sealed rows"]
  MK --> AK["Hub Ed25519 approval key"]
  MK --> BK["Backup key, separate"]
```

| Key | Location | Lifetime |
|---|---|---|
| Recovery key | Paper or hardware token, offline | Years |
| Master key | `master.key`, mode `0600`, or OS keystore or TPM | Life of the install |
| Data key, per class | `key_versions` row, ciphertext only | 90 days |
| Hub approval key | `hub_keys`, private part sealed | 180 days |
| TLS key | Tailscale Serve, or a `0600` file | 90 days |
| Backup key | Offline, never with the backup | Per backup set |

## Envelope encryption

A row is sealed with a data key. The data key is sealed with the master key. The sealed row records the data key version, so a rotation does not need to re-seal every row at once.

```text
sealed row = "v1:<key_version>:<nonce><ciphertext>"     sealed with the data key
data key   = "v1:<nonce><ciphertext>"                    sealed with the master key
```

A row with an old `key_version` still opens, because the old data key stays in `key_versions` with the state `retired`. A revocation moves the key to `revoked`, and a row that points at a revoked key is refused.

## What each asset uses

| Asset | Encrypted with |
|---|---|
| Provider keys | Data key, class `provider` |
| Secret broker values | Data key, class `secret` |
| Hub approval key | Data key, class `signing` |
| Screenshots and media | Data key, class `capture` |
| Evidence artifacts | Data key, class `artifact` |
| Owner password | Argon2id hash, not encryption |
| Machine secret | Argon2id hash, not encryption |
| Session token | SHA-256 hash of a 256-bit random token |
| Audit log | Not encrypted. Hash chain, `0600`, append-only trigger. |
| Backups | Backup key, plus a signature from the hub key |

## Database at rest

Default: file mode `0600` plus full-disk encryption from the operating system. Secrets are sealed per column, so a database copy alone yields no provider key.

Optional, Phase 10: SQLCipher for the whole file, for an install on a shared host. It adds a second crypto path and a key that must be present at start, so it is not the default.

## Rotation

A rotation adds a new key version, seals new rows with it, and leaves old rows readable. A background job re-seals old rows oldest first. A rotation writes an audit row. A failed verification keeps the old key active and stops the rotation.

## Loss

| Lost | Effect | Recovery |
|---|---|---|
| Master key | Sealed values are unreadable | Restore the offline recovery key, or re-enter each key and secret |
| Approval key | No new grant can be signed | Regenerate and re-pin on each agent |
| Recovery key | No recovery path | Documented as unrecoverable |
| Backup key | The backup set is unreadable | Keep two copies in separate locations |
| Machine secret | One machine cannot connect | Re-enrol the machine |

## Tests

- `secret_store::tests::another_key_cannot_open`
- `secret_store::tests::tampering_is_detected`
- `keys::tests::a_row_sealed_with_an_old_version_still_opens`
- `keys::tests::a_revoked_key_is_refused`
- `keys::tests::rotation_keeps_old_rows_readable`

## Gaps

- The TPM and OS keystore backends are Phase 2.
- The background re-seal job is Phase 2.
- SQLCipher is Phase 10.
- The support-bundle scanner is Phase 10.
