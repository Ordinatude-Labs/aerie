# Supply chain

Status: draft.

A package, a plugin, or an update runs code. Each one needs a verified source before it runs.

Parent: [docs/README.md](../README.md).
Design source: [7.11 Software install and supply-chain verification](../plan/implementation-plan.md#711-software-install-and-supply-chain-verification), [7.18 Trusted external packages and automatic updates](../plan/implementation-plan.md#718-trusted-external-packages-and-automatic-updates).

## Phase 0 baseline

| Control | Where | Status |
|---|---|---|
| Lockfile for Rust | `Cargo.lock` | In place |
| Lockfile for the UI | `ui/pnpm-lock.yaml` | In place |
| License, ban, and source policy | `deny.toml` | In place, `cargo deny check` passes |
| Known advisories | `.cargo/audit.toml` | In place, `cargo audit` passes |
| UI audit | `pnpm audit` in CI (planned) | Tracked for Phase 4 |
| Format, lint, test gate | `.github/workflows/ci.yml` | In place |
| SBOM | `scripts/sbom.py`, CycloneDX 1.5 from `Cargo.lock` | In place, `scripts/check.sh` validates it and both the local release script and the release workflow write it before the checksums, so the signature covers it |

## Bans

`deny.toml` refuses a second TLS stack and a second hashing stack:

- `openssl`, `openssl-sys`, `native-tls`.

A second stack is an audit problem, not a size problem. The hub uses rustls.

## Accepted advisory

`RUSTSEC-2023-0071` names `rsa` 0.9.10. The crate is in `Cargo.lock` as an optional dependency of `sqlx-macros-core`. No Aerie crate enables a feature that builds it, and `cargo tree -i rsa` finds no path to it. Aerie does not do RSA.

The ignore is in `.cargo/audit.toml` with the reason. Remove it when `sqlx` drops the dependency.

`RUSTSEC-2026-0543` (`chrono`) and `RUSTSEC-2026-0555` (`chrono-tz`) are
unmaintained advisories with no patched release. Both crates are used directly
for scheduling and timezone conversion, and Slint pulls `chrono` as well, so the
replacement is tracked rather than finished. The per-id ignores, the accepted
risk, and the exit condition are in `deny.toml` and
[docs/operations/dependency-security-review.md](../operations/dependency-security-review.md).

## Release signing design

The release plan:

1. The build runs on a clean runner from a signed tag.
2. The build writes an SBOM and a checksum file, in that order, so the checksum file covers the SBOM and the signature covers both.
3. A release key signs the manifest of artifacts.
4. The hub verifies the manifest against the pinned key.
5. The agent verifies the artifact hash before it replaces a binary.
6. A revoked or expired key is refused.

The signing key lives offline or in a hardware token. It is not on a build runner.

## Local commands

```bash
cargo deny check
cargo audit --db "$HOME/.cargo/advisory-db-audit"
(cd ui && pnpm audit --audit-level=high)
```

`scripts/check.sh` runs the same checks as CI. Use it before a push.

The gate also runs the two binary-level checks, which the unit tests cannot make:
`scripts/drill.sh` backs a populated store up and restores it, and
`scripts/smoke.sh` starts a real hub and a real agent, enrols a machine over the
wire, dispatches one job, reads its output back, and verifies the audit chain. A
fleet link that compiles and cannot run fails the gate.
