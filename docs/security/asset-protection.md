# Asset protection and key hierarchy

Status: current as of 2026-12-22, internal review only; no external review yet.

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
  MK --> AK["Approval signing key (Ed25519), private half sealed with the master key"]
  AK --> AG["Agent public half, pinned at enrolment"]
  MK --> BK["Backup key, separate"]
```

| Key | Location | Lifetime |
|---|---|---|
| Recovery key | Paper or hardware token, offline | Years |
| Master key | `master.key`, mode `0600`, or OS keystore or TPM | Life of the install |
| Data key, per class | `key_versions` row, ciphertext only | 90 days |
| Approval signing key | `hub_keys`: the private half sealed with the master key, the public half in the clear because it is public | Life of the install, retired by rotation |
| TLS key | Tailscale Serve, or a `0600` file | 90 days |
| Backup key | Offline, never with the backup | Per backup set |

## Unlock methods

The master key is opened by one method at start. An unavailable method is an
error with a reason, never a fallback.

| Method | Key comes from | Status |
|---|---|---|
| `file` | `master.key`, `0600` | Done |
| `env` | `AERIE_MASTER_KEY` | Done, discouraged |
| `passkey` | The WebAuthn PRF extension | Done |
| `recovery` | The offline recovery string, Argon2id | Done |
| `tpm` | A TPM 2.0 sealed blob, bound to PCR 7 | Done, built in `devcontainer/tpm` |
| `keystore` | The operating system credential store | Done, no system library needed |

Select the method with `AERIE_KEY_METHOD`. The default is `file`.

```bash
AERIE_KEY_METHOD=passkey aerie-hub --data-dir /var/lib/aerie store status
aerie-hub --data-dir /var/lib/aerie key status
```

`key status` prints the selected method, whether it is ready, the reason when it
is not, the number of passkeys, and the envelopes that hold the master key.

## Passkey unlock

A passkey is a WebAuthn credential. With the PRF extension the authenticator
returns a stable 32-byte secret for a salt that Aerie chooses. Aerie derives a
key-encryption key from it with HKDF-SHA256 and seals the master key with that
key.

What this buys: the sealed master key is on disk, but it is useless without the
authenticator. A copied data directory does not open it.

The hub verifies the assertion offline:

1. The credential identifier matches a stored credential.
2. The challenge was issued by this hub and is unused.
3. `rpIdHash` is the SHA-256 of the relying party identifier.
4. The user-presence flag is set.
5. The signature verifies over `authenticatorData || SHA-256(clientDataJSON)`.
6. The counter did not go backwards.
7. The PRF result is 32 bytes.

Accepted algorithms: ES256 and EdDSA over Ed25519. Any other COSE algorithm is
refused.

Commands:

```bash
# Issue a single-use challenge for the browser.
aerie-hub key challenge --purpose unlock --ttl 120

# Store a credential and seal the master key with it.
aerie-hub key passkey-enrol --json enrol.json

# Unlock with an assertion from the browser.
aerie-hub key passkey-unlock --json assertion.json --challenge <hex>
```

`enrol.json` holds `label`, `rp_id`, `credential_id_hex`, `cose_key_hex`,
`prf_salt_hex`, and `prf_output_hex`. The assertion file holds
`credential_id_hex`, `authenticator_data_hex`, `client_data_json`, and
`signature_hex`.

The relying party identifier comes from `AERIE_RP_ID`, and defaults to
`localhost`.

## TPM unlock

The master key is sealed to the TPM as a sealed data object, as a child of a
primary storage key. The primary key comes from a fixed template under the owner
hierarchy, so it is the same on every start and nothing but the sealed blob has
to be stored.

The sealed blob lives in `key_envelopes` as `private|public`, both in hex. The
plaintext key never touches the disk.

The object carries an authorization policy over PCR 7, the PCR that holds the
secure-boot state. The policy digest comes from a trial session with the same
selection, so it does not depend on the live PCR values. At unseal, the TPM
compares the policy with the live values and refuses on a mismatch.

`userWithAuth` stays clear on purpose. With it set, a plain password would open
the object and the policy would not apply to `unseal`.

The check that proves it:

```bash
scripts/tpm-dev.sh pcr-check
```

It seals, unseals, extends PCR 7, and unseals again. The second unseal must
fail.

Build and test need the TSS 2.0 libraries and a TPM:

```bash
scripts/tpm-dev.sh build
scripts/tpm-dev.sh test
```

```bash
# Seal the master key to this machine's TPM.
aerie-hub --data-dir /var/lib/aerie key tpm-enrol --label "workstation"

# Restore the master key from the TPM after the file is lost.
aerie-hub --data-dir /var/lib/aerie key tpm-unlock
```

`TSS2_TCTI` selects the TPM. The default is `device:/dev/tpmrm0`. The container
sets `swtpm:host=127.0.0.1,port=2321` and starts a software TPM.

A TPM test run is serialized on purpose: a TPM has a small number of transient
object and session slots, and a parallel run exhausts them with
`TPM_RC_OBJECT_MEMORY`.

## Credential store unlock

The master key is copied into the platform store under the service name `aerie`
and an entry name that the operator chooses. `key status` proves the store works
with a write and read probe before the method is offered.

```bash
aerie-hub --data-dir /var/lib/aerie key keystore-store --entry workstation
aerie-hub --data-dir /var/lib/aerie key keystore-unlock
```

Two build variants exist:

| Feature | Store | Build dependency |
|---|---|---|
| `keystore` | Linux kernel keyring, macOS Keychain, Windows Credential Manager | None |
| `keystore-secret-service` | Linux Secret Service over D-Bus | `libdbus-1-dev`, `pkg-config` |

`keystore` is the default because it needs nothing on the host. A desktop
install should use `keystore-secret-service`, which is unlocked by the login
session and is stronger than kernel memory.

| Platform | Store | Survives a reboot | Lost on power loss |
|---|---|---|---|
| Linux, kernel keyring | Kernel memory, persistent user keyring | Yes | Yes |
| Linux, Secret Service | Desktop keyring provider | Yes | No, if the disk is encrypted |
| macOS | Keychain | Yes | No, if FileVault is on |
| Windows | Credential Manager | Yes | No, if BitLocker is on |

A weaker property than the passkey: the store is unlocked by the login session,
so an attacker who already runs as the owner in that session can read the key.
The passkey method is the answer to that case, and the recovery key is the
fallback for every case.

## Recovery key

- 52 Crockford base32 characters plus a 4-character checksum, in 14 groups of 4.
- A typo is caught by the checksum before the key derivation runs.
- Case, dashes, and spaces are ignored. I, L, and O read as 1 and 0.
- The wrapping key comes from Argon2id at 64 MiB, 3 iterations, 1 lane.
- Printed once at setup, on standard output, never to the log.
- `aerie-hub key recover` reads it from standard input and writes `master.key`.
  It refuses to overwrite an existing file without `--replace`, and moves the old
  file to `master.key.replaced` first.

```bash
aerie-hub --data-dir /var/lib/aerie store init --password-stdin
# The recovery key is printed once. Store it off this machine.

# Later, if master.key is lost:
aerie-hub --data-dir /var/lib/aerie key recover
```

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
| Hub approval key (private half) | Sealed with the master key, `hub_keys.private_key_encrypted` |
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
- `master_key::tests::keystore_reports_what_is_missing`
- `tpm::tests::a_sealed_key_unseals_to_the_same_bytes` (container)
- `tpm::tests::the_blob_does_not_hold_the_key_in_clear` (container)
- `tpm::tests::enrol_then_unlock_through_the_database` (container)
- `passkey::tests::a_valid_assertion_verifies`
- `passkey::tests::a_replayed_counter_is_refused`
- `passkey::tests::enrol_then_unlock_end_to_end`
- `passkey::tests::a_challenge_is_single_use`
- `recovery::tests::enrol_then_recover`
- `recovery::tests::a_typo_is_caught_by_the_checksum`
- `recovery::tests::the_envelope_does_not_hold_the_master_key_in_clear`
- `keystore::tests::store_then_load_round_trips`
- `keystore::tests::two_users_do_not_collide`
- `keystore::tests::enrol_then_unlock_through_the_database`
- `keystore::tests::the_envelope_holds_no_key_material`
- `keys::tests::a_row_sealed_with_an_old_version_still_opens`
- `keys::tests::a_revoked_key_is_refused`
- `keys::tests::rotation_keeps_old_rows_readable`

## Gaps

- The TPM backend is built only with `--features tpm`. A default build reports
  the reason and refuses `AERIE_KEY_METHOD=tpm`.
- The PCR selection is fixed to PCR 7. A user cannot choose another PCR set yet.
- A software TPM cannot prove that the sealed object never leaves the chip. Only
  hardware can prove that.
- The credential-store backend is built only with `--features keystore`. A
  default build reports the reason and refuses `AERIE_KEY_METHOD=keystore`.
- `key status` probes the store with a write and read, so a broken provider is
  reported before the method is used.
- The WebAuthn browser flow is a Phase 3 item. The hub side is done and tested.
- A passkey enrolment is not yet bound to a TPM or a platform authenticator
  policy. That is Phase 2.
- The background re-seal job is Phase 2.
- SQLCipher is Phase 10.
- The support-bundle scanner is Phase 10.
