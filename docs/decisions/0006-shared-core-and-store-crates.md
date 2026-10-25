# 0006: Shared core and storage crates

Status: draft.

Parent: [docs/README.md](../README.md).

## Context

The plan named the hub and the agent as separate binaries. It did not name the crates that both need: identifiers, the error type, canonical JSON, redaction, and the secret wrapper. It also did not name the crate that owns the SQLite schema, the audit chain, and the secret sealing.

A copy of those pieces in each binary would drift. The audit chain in particular must be identical on both sides, because the agent writes its own chain.

## Decision

Add two crates to the workspace:

- `crates/core` (`aerie-core`): identifiers, `AerieError`, canonical JSON, SHA-256 helpers, the redactor, the secret wrapper, and a clock helper. No storage, no network.
- `crates/store` (`aerie-store`): the SQLite pool, the migrations, the single-owner bootstrap, the audit hash chain, the sealed secret store, and the bundle version records.

`aerie-core` offers an optional `sqlx` feature. Only `aerie-store` enables it, so a `sqlx::Error` converts into `AerieError` with `?` in the storage layer and the protocol crate stays free of the database.

## Consequences

- `aerie-protocol` depends on `aerie-core` and `aerie-policy`. It does not depend on `sqlx`.
- The audit chain lives in one place. The hub and the agent call the same function.
- The secret wrapper and the redactor are available to the agent without a database.
- The plan's repository layout is updated with the two crates.
- A future split of `aerie-store` into a hub-side part and an agent-side part stays possible, because the migrations are one folder.

## Alternatives considered

- **Put the shared types in `aerie-protocol`.** Rejected: an identifier and an error type are not wire types, and the storage crate would then depend on the protocol crate.
- **Put the storage in `aerie-hub`.** Rejected: the agent needs the audit chain and the same error mapping, and a binary crate cannot be reused.
- **Make `sqlx` a hard dependency of `aerie-core`.** Rejected: it pulls a database driver into every binary and into the fuzz targets.

## References

- [6. Repository layout](../plan/implementation-plan.md#6-repository-layout)
- [7.3 Hub crate](../plan/implementation-plan.md#73-hub-crate)
