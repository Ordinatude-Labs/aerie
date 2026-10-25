# 0008: Passkey and recovery unlock for the master key

Status: draft.

Parent: [docs/README.md](../README.md).

## Context

ADR 0007 gives the master key to one file with mode `0600`, wrapped data keys,
and column sealing. That protects a database copy. It does not protect against:

- A stolen laptop where the disk is already unlocked.
- A copied data directory on a host the owner does not control.
- The loss of `master.key`, which makes every sealed value unreadable.

There is also a practical need: the owner is a person at a keyboard, and a
passkey is the normal way a person proves presence now.

The environment has no TSS 2.0 development libraries and no Secret Service
provider, so a TPM backend and an OS keystore backend cannot be built or tested
here.

## Decision

Add two unlock methods that can be built and tested without extra system
libraries, and make the choice explicit and fail-closed.

1. **Passkey unlock.** A WebAuthn credential with the PRF extension supplies a
   stable 32-byte secret. Aerie derives a key-encryption key with HKDF-SHA256
   and seals the master key with it. The hub verifies the assertion offline:
   credential identifier, single-use challenge, `rpIdHash`, user presence,
   signature over `authenticatorData || SHA-256(clientDataJSON)`, a monotonic
   counter, and a 32-byte PRF result. Only ES256 and EdDSA over Ed25519 are
   accepted.
2. **Recovery key.** 256 bits shown as 52 Crockford base32 characters plus a
   4-character checksum. The wrapping key comes from Argon2id at 64 MiB, 3
   iterations, and 1 lane, with the parameters stored next to the envelope. The
   key is printed once to standard output, never to the log.

Supporting rules:

- The method is selected by `AERIE_KEY_METHOD`, default `file`.
- A method that cannot work stops the start with the reason and a fix. There is
  no fallback to a weaker method.
- Each method stores an envelope: method, key derivation, salt, wrapped master
  key, and verifier. The verifier turns a wrong secret into a clear message.
- An envelope is never deleted; it is revoked.
- A challenge is single use and is consumed in the same transaction as the
  counter update.
- The `tpm` and `keystore` methods exist in the enum and report exactly what is
  missing, so the behavior is uniform when a build gains those backends.

## Consequences

- A copied data directory does not yield the master key when the passkey method
  is enrolled. The attacker needs the authenticator.
- A lost key file is recoverable, which removes the single point of loss that
  ADR 0007 accepted.
- The owner must keep the recovery key off the machine, or it is just another
  copy of the secret.
- The recovery key derivation costs about 100 ms per attempt on this class of
  machine, so a stolen database is slow to attack.
- Two methods can be enrolled at once, which is the point: one for daily use,
  one for a disaster.
- A passkey enrolment is not yet bound to a platform-authenticator policy.
  Phase 2 adds the attestation and policy check.
- The TPM backend was first left unbuilt, because the host had no TSS 2.0
  libraries. It is now built and tested inside `devcontainer/tpm`, which carries
  the libraries and a software TPM. The host stays clean and CI can run the same
  image.
- The credential-store backend is now built as well, behind `--features
  keystore`. It needs no system library, because each platform offers one:
  the kernel keyring or the Secret Service on Linux, the Keychain on macOS, and
  Credential Manager on Windows. A probe check proves the store works before the
  method is offered, and the limits are written down rather than glossed over:
  a store unlocked by the login session does not stop an attacker already
  running in that session.

## Update: the TPM backend in a container

The reason the TPM backend was deferred was a missing build dependency, not a
design problem. A container removes that reason:

- `devcontainer/tpm/Dockerfile` installs `libtss2-dev`, `pkg-config`, `swtpm`,
  and `tpm2-tools` on the Rust image.
- The entrypoint starts a software TPM and waits for it.
- The source is bind-mounted, and the container runs as the host user, so no
  file under `target/` becomes root-owned.
- `scripts/tpm-dev.sh` wraps build, test, and any other command.
- `.github/workflows/tpm.yml` runs the clippy step and the test step in the same
  image, and only when a TPM path changes.

The sealed object is bound to a PCR policy over PCR 7. The object keeps
`userWithAuth` clear, because with it set a plain password opens the object and
the policy is bypassed for `unseal`. Verified in the container: an unseal with
the original PCR 7 value succeeds, and an unseal after `tpm2_pcrextend 7` is
refused.

Verified in the container: seal and unseal round trip, the blob holds no
plaintext key, a tampered private part is refused, a tampered public part is
refused, and an end-to-end `key tpm-enrol` then `key tpm-unlock` restores a
byte-identical master key after `master.key` is deleted.

## Alternatives considered

- **TPM sealing only.** Rejected here: it cannot be built or tested in this
  environment, and it does not help a different machine or a lost key file.
- **A password only.** Rejected: a password in the owner's head is weaker than a
  hardware-bound credential and easier to phish.
- **A passkey without PRF, used only as a yes/no gate.** Rejected: it proves
  presence but does not hold key material, so a copied directory plus a modified
  binary would still open the key.
- **Store the master key in the OS keychain only.** Rejected as the only method:
  it is unavailable on headless servers and does not survive a reinstall.

## References

- [7.46.3 Unlock methods](../plan/implementation-plan.md#7463-unlock-methods)
- [Asset protection](../security/asset-protection.md)
- [0007: Envelope encryption with per-class data keys](0007-envelope-encryption-and-key-classes.md)
