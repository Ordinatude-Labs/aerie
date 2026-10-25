# 0007: Envelope encryption with per-class data keys

Status: draft.

Parent: [docs/README.md](../README.md).

## Context

Provider keys, secret broker values, the hub signing key, captures, and artifacts need encryption at rest. A single key for all of them has two problems:

- One leaked key opens everything.
- A rotation forces a re-seal of every row in one step, which is slow and unsafe to interrupt.

The earlier design said "encrypt with the master key". That is not enough on a shared host and it makes rotation a big-bang operation.

## Decision

Use envelope encryption with a data key per class of data.

- Classes: `provider`, `secret`, `signing`, `capture`, `artifact`.
- A data key is 32 random bytes, sealed with the master key, and stored in `key_versions` with a version, a state, and a timestamp.
- A sealed row names its class and version: `v1:<class>:<version>:<nonce><ciphertext>`.
- The active version seals new rows. A retired version still opens old rows. A revoked version is refused.
- A rotation retires the active version, adds the next one, and re-seals old rows in the background.
- One active version per class, enforced by a partial unique index.
- A key version row is never deleted. The trigger refuses a delete, and revocation is the only way to stop use.

## Consequences

- A database copy without the master key yields no provider key and no secret.
- A rotation is incremental and interruptible. A row keeps the version that sealed it.
- A leaked class key does not open another class.
- The database has two indexes and one more table.
- A row can point at a missing version, which is an error, never a fallback.
- The master key remains the single point of loss. Documented in §7.46.7 and covered by the offline recovery key.

## Alternatives considered

- **Seal every row with the master key.** Rejected: no rotation path and a wide blast radius.
- **Seal every row with one data key.** Better, but a capture key and a provider key then share one secret.
- **Use SQLCipher for the whole file.** Rejected as the default: it needs the key at start, adds a second crypto path, and does not survive a copy of the file when the key is also on the host. Kept as a Phase 10 option.
- **Use the OS keystore for every secret.** Rejected: the keystore has a size and call-rate limit and is not available on every target.

## References

- [7.46 Asset protection and key hierarchy](../plan/implementation-plan.md#746-asset-protection-and-key-hierarchy)
- [Asset protection](../security/asset-protection.md)
