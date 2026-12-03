# Dependency and security review

Status: current as of 2026-12-03.

This records the supply-chain decisions made to keep `cargo deny check` green. It
is the place a future reader looks when an `ignore` entry in `deny.toml` asks why
it exists and when it may be removed.

## Resolved without an ignore

| Advisory | Crate | Fixed by |
|---|---|---|
| RUSTSEC-2026-0620 | `curve25519-dalek` 4.1.3 (through `age`/`x25519-dalek`) | `age` 0.13 and `ed25519-dalek` 3, which use `curve25519-dalek` 5.1.0 |
| RUSTSEC-2026-0592 | `url` 2.5.8 | `cargo update -p url --precise 2.5.9` |
| — (yanked) | `pin-project-lite` 0.2.17 | `cargo update -p pin-project-lite` to 0.2.19 |

The `age` bump also removed `p256` 0.13.2 and `crypto-bigint` 0.5.5, so the old
`RUSTSEC-2026-0387` ignore is gone from both `deny.toml` and
`.cargo/audit.toml`; its condition was "remove when age accepts p256 0.14", and
`age` 0.13 does.

`ed25519-dalek` 3 takes its generator from `rand_core` 0.9 while the workspace
`rand` is 0.8. `crates/store/src/hub_keys.rs` therefore fills a 32-byte seed from
`rand::rngs::OsRng` and calls `SigningKey::from_bytes`; test fixtures do the same
with `rand::random::<[u8; 32]>()`. `crates/hub/src/secrets.rs` keeps an
`#[allow(deprecated)]` on its test module because the tests intentionally create
x25519 age identities, the format already on disk, which `age` 0.13 deprecates
for new secrets but still reads.

The desktop's `aerie-orbit` path dependency now carries the workspace version
`0.0.0`, so `cargo deny` no longer reads it as a wildcard. The `gl-orbit` feature
is unchanged.

## Accepted: chrono and chrono-tz

`deny.toml` ignores two unmaintained advisories by id, with the acceptance date
in the reason:

- `RUSTSEC-2026-0543` — `chrono`
- `RUSTSEC-2026-0555` — `chrono-tz`

There is no patched release for either; upstream recommends `jiff` or `time` for
new work. A replacement is not a dependency bump here:

- `aerie-store`'s notification rules return `chrono_tz::Tz`, so the type is part
  of that crate's surface.
- The hub's scheduler, cron parser, and notification rules walk civil time with
  `chrono`'s `Datelike`/`Timelike` and `chrono-tz`'s timezone database.
- Slint's core (`i-slint-core`) depends on `chrono` transitively, so `chrono`
  cannot leave `Cargo.lock` even if every Aerie call site moves.

Risk accepted: neither advisory describes a memory-safety or correctness defect.
They mark the crates as unmaintained, which means a future bug would not receive
a coordinated fix. Aerie uses them for calendar arithmetic, not for signature
verification or key handling, so the blast radius of a latent bug is scheduling
and display rather than secret disclosure.

Exit condition: remove an ignore when that crate is revived, when a maintained
release exists, or when the listed call sites have moved to `jiff`. The ignore is
per-advisory id and does not suppress the advisories check.

Verification on 2026-12-03:

```bash
cargo deny check              # advisories ok, bans ok, licenses ok, sources ok
cargo audit --db "$HOME/.cargo/advisory-db-audit"
```
