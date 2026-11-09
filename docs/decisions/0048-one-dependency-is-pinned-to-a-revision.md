# 0048: One dependency is pinned to a git revision, to ship a patched SQLite

Status: accepted.

Parent: [docs/README.md](../README.md).

## Context

`cargo audit` fails this tree on **RUSTSEC-2026-0459** (CVE-2026-119375): SQLite before 3.54.0 can
return uninitialized page-cache memory when a database is opened beside a `-wal` whose page size
differs from the file's. sqlx builds `libsqlite3-sys` with its `bundled` feature, so the affected
SQLite is the copy inside every hub binary.

This project does not ignore an advisory it can close, so the question was whether it can be closed.
Six facts, each checked rather than assumed:

1. The patched crate is `libsqlite3-sys` **0.39.0** (SQLite 3.54.0) or 0.39.1 (3.54.1). The advisory
   marks everything below 0.39 as affected.
2. **sqlx 0.9.0**, the newest release, requires `libsqlite3-sys >=0.30.1, <0.38.0`. Bumping to 0.39 is
   refused by cargo, and `[patch.crates-io]` cannot help: a patch has to satisfy the requirement it
   replaces.
3. There is **no sqlx 0.9.1**. The crates.io index was read directly on 2026-11-09: the newest entry is
   `0.9.0`, published 2026-05-21.
4. Upstream **has** widened the bound to `<0.40.0`, merged on `main` as
   [launchbadge/sqlx#4502](https://github.com/launchbadge/sqlx/pull/4502) (merge commit
   `10462fa4414c6c7f1ed1d39bb31678e3b726878c`, 2026-11-08), and has not released it.
5. Linking the host's SQLite instead of the bundled one (`sqlite-unbundled`) is not a way out: this
   machine's `libsqlite3` is **3.45.1**, older than the bundled 3.51.3, and it would put a system
   library at runtime into a binary that deliberately has none.

So: with released crates the advisory cannot be closed, and the only route that closes it is upstream's
own fix, unreleased.

## Decision

**`sqlx` is pinned to the exact revision `10462fa4414c6c7f1ed1d39bb31678e3b726878c`** of
`https://github.com/launchbadge/sqlx`, the merge commit of #4502, and `libsqlite3-sys` is held at
**0.39.1** — SQLite 3.54.1. The `RUSTSEC-2026-0459` ignore is deleted, and `cargo audit` passes with no
vulnerability in the tree.

Four rules go with it, because a git dependency is a supply-chain change and a supply-chain change
without rules is a habit:

1. **A revision, never a branch or a tag.** `rev`, not `branch` or `tag`: a branch is a moving target
   and a tag can be moved. The revision is in `Cargo.toml` next to a comment saying why it is there.
2. **It is temporary and it says so.** The comment in `Cargo.toml` says to return to
   `version = "0.9"` when 0.9.1 is published, and
   [issue #66](https://github.com/Ordinatude-Labs/aerie/issues/66) stays open with exactly that as its
   close condition. This record does not authorise a second git dependency; another one is another
   decision.
3. **The lock file is committed**, so every build uses the same SQLite. `Cargo.lock` records
   `libsqlite3-sys 0.39.1` and the sqlx source with its revision; a build that silently took a
   different revision would change the shipped database engine.
4. **The bundled engine is the one tested.** `cargo tree -i libsqlite3-sys` is part of the check: a
   tree that resolved 0.39.1 without the `bundled` feature would pass an audit and ship whatever the
   host had.

**The owner's call, recorded.** The engineering judgement here is that a shipping binary carrying a
medium-severity memory-disclosure advisory is worse than a pinned revision of a library this project
already depends on, built from upstream's own fix. The alternative — carrying the ignore until a
release — was offered and declined in favour of the fix.

## Consequences

- **The SQLite in every binary moves from 3.51.3 to 3.54.1.** That is a database engine upgrade: the
  migrations, the `Any` layer's flag decoding, and the Postgres twin's catalogue agreement are all
  re-proved by the gate rather than assumed.
- **Building requires network access to github.com** for the sqlx sources, on a fresh checkout. This
  project's release builds already fetch from crates.io, so the class of dependency is the same; a
  fully offline build was already impossible.
- **No dependency is added.** The tree gets smaller: `rsa`, `pem-rfc7468`, `pkcs1` and
  `num-bigint-dig` are gone with sqlx 0.9, which is what let `RUSTSEC-2023-0071`'s ignore be deleted
  too.
- **The ignore list is down to one entry**, `RUSTSEC-2026-0387` (crypto-bigint, unreachable through
  `age`'s x25519 use), and its own comment says what would remove it.
