# 0014: Postgres, two hubs, and a failover that is a lease

Status: accepted 2026-10-29. Step 1 of six is built: the Postgres server the work will be
tested against, and the inventory in `scripts/postgres-readiness.py`.

Parent: [docs/README.md](../README.md).
Supersedes nothing. Amends [0001](0001-single-owner-deployment.md) only in that a
deployment may now run two hubs against one database.

## Context

Every deployment so far is one hub and one SQLite file, and the plan's §7.31 asks for a
second hub and a Postgres store. The inventory says what that costs:

- **432 `SqlitePool` mentions in 51 files.** The pool type is in every function signature in
  the store and in the hub that passes it around.
- **18 of 54 migrations hold a construct only SQLite accepts**: 24 `STRICT` tables, 6
  `AUTOINCREMENT` columns, and 15 triggers whose bodies are SQLite's `RAISE(ABORT, …)`.
- The SQL in the store is written for SQLite: `INSERT OR REPLACE`, `INSERT OR IGNORE`,
  `datetime()`, and `?` placeholders.
- Thirteen of the fifteen triggers are append-only guards — `audit_events_no_update`,
  `key_envelopes_no_delete`, `outbound_receipt_no_delete`, and their siblings — which are
  integrity guarantees, not conveniences. Two more are single-row invariants
  (`users_single_owner`, `workspaces_single_default`); the first is the one that Teams
  removes.

A second hub changes a different thing: today the hub *is* the state. Sessions, the admin
socket, the dead-man switch, the scheduler lease, and the in-process rate-limit buckets all
live in one process, and a second process with the same database would double-fire every
schedule and answer the same job twice.

## Decision

**One store API, two dialects, and a lease that is the only thing that grants a hub the
right to act.**

1. **Dialect-separated migrations.** `crates/store/migrations/sqlite/` keeps today's files
   byte for byte; `crates/store/migrations/postgres/` holds the same sequence in Postgres
   DDL. A migration is identified by the same number in both, and a test applies both sets
   to their servers and compares the resulting catalogue: table names, column names, and
   column types mapped through one table. A migration that exists in one directory and not
   the other fails that test.
2. **One pool type: `sqlx::Any`.** `SqlitePool` becomes `AnyPool` throughout, and the places
   that need a concrete type get accessor helpers (`row_i64`, `row_text`, `row_opt_i64`)
   instead of `try_get::<i64, _>`, because SQLite's INTEGER and Postgres's BIGINT are not the
   same type to `Any`. Queries are written in the common subset; the readiness script lists
   every construct that is not in it, and the list is worked down to zero.
   Two facts measured since this decision was written constrain it further, and both are
   under "What `Any` can carry" below: the driver does not translate placeholders, so every
   query is rewritten from `?` to `$1`, `$2`, …; and it decodes only nine types, so the
   Postgres schema uses the same `TEXT`, `INTEGER`, `REAL`, and `BLOB` the SQLite schema
   already uses rather than Postgres's own types.
3. **`STRICT` is not replaced.** Postgres columns are typed, which is what `STRICT` was
   buying in SQLite. The Postgres DDL names real types; the SQLite DDL keeps `STRICT` and
   nothing changes there.
4. **The thirteen append-only triggers become one function.** Postgres gets a single
   `aerie_no_write()` returning `trigger` that raises unless `TG_OP = 'INSERT'`, bound with
   `BEFORE UPDATE OR DELETE` to each of the thirteen tables. That is fewer lines than
   thirteen copies and the same guarantee. The two single-row invariants move into the store
   functions that write them, because a trigger cannot see a role change's intent:
   `users_single_owner` is removed by the Teams work anyway, and `workspaces_single_default`
   becomes a function that updates the previous default in the same transaction.
5. **Failover is a lease row, not a heartbeat between hubs.** The row holds the holder's
   identifier, the epoch, and the expiry; it is a row named `hub` in the `leases` table,
   because that table already had the first and the last and an `epoch` column was the whole
   of what was missing. A hub that wants to serve takes it with one `INSERT … ON CONFLICT DO
   UPDATE … WHERE expires_at <= $4 RETURNING epoch` — atomic in both dialects, which
   `SELECT … FOR UPDATE SKIP LOCKED` is not, because SQLite has no row lock and the shared
   layer cannot express the clause. The term is fifteen seconds and the renewal is every
   five, so three renewals can fail before the row is free. A hub that cannot renew stops
   serving: it closes the listener, ends the sessions, and drops its admin socket, because a
   hub that keeps answering with a stale view of the queue is worse than a hub that is down.
   A hub that receives `SIGTERM` hands the lease over instead of leaving the standby to wait
   out the expiry; the interrupt is not handled, because installing a `SIGINT` handler broke
   the interactive terminal (plan §7.49.87), so a Ctrl-C falls back to the expiry. The epoch increments on every takeover.
   The ADR also said every row a hub writes carries the epoch it acted under, and that
   `audit_events` gains a `hub_id`; both are built. `crates/store/src/term.rs` holds the term
   of the process, `serve` sets it after the lease is taken and before the listener binds, and
   clears it when the term ends. `audit_events` gains `hub_id`, `epoch`, and `format`, and
   `jobs` gains `epoch`. The term is inside the row hash, which is why `format` exists: a row
   written before the columns were there carries `format = 1` and hashes without them, a row
   that names a term carries `format = 2` and hashes with it, and `verify_chain` picks the
   function from the row. An existing chain therefore still verifies, and a term cannot be
   reassigned without breaking the chain — measured, an `UPDATE audit_events SET epoch = 2`
   makes `verify` report the row. A process that holds no term (the command line, the
   standalone `api` listener) writes `NULL`, which is the honest answer: it is the operator's
   process and not a hub. A job queued under one term and dispatched under another is a
   failover and is logged as one.
6. **SQLite stays, with one hub.** A SQLite deployment refuses a second hub at startup with
   the reason: the file is a single-writer store and a lease in it that two processes cannot
   both reach is not a lease. The doctor says which mode a deployment is in.

   **A note added on 2026-11-09, after the race was found.** The lease is taken *after* the store
   is opened, so it stops a second hub from *serving* and cannot stop it from *migrating*. Two
   openers of one fresh SQLite file both read an empty `_sqlx_migrations`, both apply migration 1,
   and the loser exits with "table users already exists" about a database that is fine. What is
   built is a process-wide mutex around a file store's open-and-migrate in
   `crates/store/src/pool.rs`, which is where the race actually happens: the window starts its hub
   on a thread and its own first-run helpers open the same store a moment later
   (`crates/store/tests/two_openers.rs` is that race as a test). Two *processes* meeting at the same
   instant are still not serialized — a lock file or an advisory lock in the store would be the fix,
   and neither is built. It is written here rather than left to be discovered.

## What `Any` can carry

Both limits below were measured against PostgreSQL 16 and `sqlx` 0.8.6 with `AnyPool`
before any of the store was converted, because a pool swap that turns out not to work is a
pool swap that has to be undone across forty-seven files.

**Placeholders are not translated.** `SELECT CAST(? AS BIGINT)` is a syntax error at
Postgres, because the driver sends the statement unchanged. `$1` is accepted by both: it is
a positional parameter to Postgres, and SQLite treats `$1` as a named parameter, so the same
text binds the same way in both. `$1` used twice works in both and means one parameter.
`LIMIT $1` and `OFFSET $1` infer their type from context and need no cast. So every query
is rewritten from `?` to `$1`, `$2`, … in order of appearance, which preserves meaning
because a repeated `?` was two parameters and `$1` repeated is one. There are 356 SQL
literals holding a `?` across 47 files, and `scripts/sql-placeholders.py` counts them and
can fail the build on any that remain, so the conversion cannot go backwards.

**Nine types, and no others.** The driver decodes `Null`, `Bool`, `SmallInt`, `Integer`,
`BigInt`, `Real`, `Double`, `Text`, and `Blob`. A tenth type the port met on its first day is
`name`: every column of `information_schema.columns` and of `pg_trigger` is a `name`, so a
query against a system catalogue fails with *Any driver does not support the Postgres type
PgTypeInfo(Name)* until the column is cast to `text`. It does not decode `timestamptz`, and a query
that returns one fails at the client rather than at the server — `SELECT now()` through
`AnyPool` reports *"Any driver does not support the Postgres type PgTypeInfo(Timestamptz)"*.
That is why the Postgres DDL does not get the types a Postgres schema would normally use:
time stays `TEXT` in the format the SQLite store already writes, counts stay `INTEGER` and
`BIGINT`, and money stays `INTEGER` minor units. This is not a compromise the store pays for
— the SQLite schema is already 335 `TEXT`, 170 `INTEGER`, one `REAL`, and one `BLOB`, none
of which needs to change — but it is a rule the catalogue-parity test has to enforce, because
the obvious way to add a column in Postgres (`timestamptz`, `uuid`, `numeric`, `jsonb`) is
a column the driver cannot read back.

**The connection options are the URL's, and the URL carries four.** `AnyConnectOptions`
is built from a connection string, and the SQLite driver's parser accepts `mode`, `cache`,
`immutable`, and `vfs` there and rejects anything else. The WAL journal, `foreign_keys`, and
the busy timeout are not URL parameters, so they cannot be set the way `SqliteConnectOptions`
sets them today, and `foreign_keys` is per connection: setting it once on a pooled connection
leaves the other four in the pool without it. The pool therefore gets an `after_connect` hook
that runs the pragmas on each new connection, chosen by the URL scheme, and a test that reads
`PRAGMA foreign_keys` back from a second connection proves the hook ran on all of them.

**A flag is an integer, not a `bool`.** Writing a `bool` works, because the layer converts
it to an integer for SQLite. Reading one does not: the column is typed `INTEGER` in the
schema, so it decodes as `i64`, and asking for a `bool` fails with *mismatched types; Rust
type `bool` is not compatible with SQL type `BIGINT`*. Some readers already compared an
`i64` to zero and the rest were the failing tests. Every flag column is read through one
helper that does the comparison, and a Rust `bool` never comes straight out of a row.

**`install_default_drivers` needs no guard of its own.** It holds a `Once` internally, so the
second call does nothing, which is what the store's own `Once` was going to do.

**The last inserted identifier is not on the result.** `AnyQueryResult.last_insert_id` is
always `None` for SQLite, because the driver maps the result without copying the identifier.
Four inserts used it to return the identifier of the row they had just written, so they
would have returned nothing. They use `INSERT … RETURNING id` and fetch a scalar instead,
which is one statement that both dialects run.

## Consequences

- The store's public API does not change shape; the pool type does, once, everywhere.
- A SQLite deployment is unaffected in behaviour and gains nothing; a Postgres deployment
  gains a second hub and a drain.
- Attribution: `audit_events` gains a `hub_id` column, and the checker that verifies the
  chain reads it. A chain written by two hubs interleaves, so the chain covers the sequence
  and the row covers the author.
- Backup, restore, and the drill become two code paths: a file copy for SQLite, a
  `pg_dump` plus a verified restore for Postgres.
- The connection string is a secret. It is read from a file or an environment variable and
  never printed; the password is never written to the audit chain.
- Postgres means a network dependency for the hub. A hub that loses the database stops
  serving rather than serving from a cache, because a cache of a queue is a queue that
  disagrees.

## Stages

Each stage lands with tests and leaves the gate green.

| # | Work | Acceptance |
|---|---|---|
| 1 | A Postgres 16 server for the work, and `scripts/postgres-readiness.py` | `psql` reaches a database as the `aerie` role; the inventory prints the counts above from the tree. On the host this was checked, the role did not exist and both scripts skipped with "no server at …": the gate reads a refused login as an absent server. Creating it once is what makes the step run — `sudo -u postgres psql -p 5433 -c "CREATE ROLE aerie LOGIN PASSWORD 'aerie' CREATEDB"` — and `postgres-check.sh` needs `CREATEDB` because it makes a scratch database per run |
| 2 | `AnyPool` throughout the store and hub, `?` rewritten to `$n`, `install_default_drivers()` at startup | **Done.** 1261 tests pass against SQLite and 1169 on Windows 11, no `SqlitePool` remains, `scripts/sql-placeholders.py --enforce` reports zero, and a test reads the three pragmas back from four pooled connections |
| 3 | The Postgres migration set, and the catalogue-parity test | **Done.** `scripts/sqlite-to-postgres.py` generates `migrations/postgres/` from `migrations/` and `--check` fails when they disagree, so there is one source of truth; `scripts/postgres-check.sh` applies the generated set to a scratch database and compares tables, columns, and triggers against an in-memory SQLite store, and the gate skips it only when no server answers |
| 4 | The store's SQL in the common subset | **Done by inspection.** The ADR named `last_insert_rowid()` ×4 and `hex()` ×4; the identifiers are `RETURNING` now, and there is no `hex()` in any Rust SQL, in any migration, or in any function that SQLite has and PostgreSQL does not. `scripts/postgres-readiness.py` reports no construct. What remains of this stage is running the suite against a second server, which stage 6 does |
| 5 | The hub lease, the epoch, and the drain | **Done, with one deviation.** The lease is a row named `hub` in the existing `leases` table rather than a table of its own: the table already held a holder and an expiry, and an `epoch` column is the whole of what was missing. It is taken with one `INSERT … ON CONFLICT DO UPDATE … WHERE expires_at <= $4 RETURNING epoch`, which is atomic in both dialects, because SQLite has no row lock to take with `SELECT … FOR UPDATE SKIP LOCKED` and the shared layer cannot express that syntax. `scripts/failover-check.sh` runs two real hubs against one store: the second is refused, a standby takes the term fourteen seconds after the leader is killed, and a clean `SIGTERM` hands it over in under a second |
| 6 | Two-hub acceptance and the operator page | **Acceptance done; the operator page is not.** `--database-url` (`AERIE_DATABASE_URL`) points a hub at a server, and `scripts/postgres-smoke.sh` runs the whole smoke run against PostgreSQL 16 in a scratch database: ninety-two steps, including the audit chain, all passing. Three defects had to be fixed to get there — `BEGIN IMMEDIATE`, `SUM` returning `numeric`, and an ambiguous upsert. `scripts/failover-check.sh` now runs both of its phases twice, once on a SQLite file and once on two scratch PostgreSQL databases: the second hub is refused, the standby takes the term fifteen seconds after the leader is killed (epoch two), and a clean stop hands it over in a second. Still to do: the operator page |

## The drain in detail

Stage 5 built the drain as a stop: the listener stops accepting and the hub closes
its sessions. That is right for a hub that lost its lease, and it is not enough for
a hub that hands the term over. The sessions it closes are the only channel a
running job reports on, so the job's row stays `running` and the hub that follows
waits for an exit that will never come.

Two signals now say which kind of stop this is. `Drain::Stop` stops at once, because
a hub that lost its lease must not answer. `Drain::Finish` sets a gate that the
dispatcher reads, so the hub starts no new job, and then waits up to
`--drain-grace` seconds (ten by default) for the jobs it holds. A job is held by a
hub when its row says `running` and `jobs.served_by` names that hub's lease holder,
which is stamped at dispatch.

The takeover completes the rule. A hub that takes the term settles every running row
that names another holder, or none, with the reason "the hub that ran it stopped
before it finished". So work is either finished by the hub that started it or ended
with a reason by the hub that follows, and no task waits for ever.

## Alternatives considered

- **One migration set with a compatibility shim.** Rejected: a translation layer between two
  dialects is a third dialect, and every future migration would have to be written for it.
- **SQLite plus a shared file lock for two hubs.** Rejected: the WAL is on one machine's
  filesystem, and a lock over NFS is not a lock this project can be sure of.
- **A second hub that serves reads only.** Rejected as the first step, not as a design: a
  read-only hub still needs the session and the queue, and the lease is what makes either
  safe. It is a reasonable later step once the lease exists.
- **Keeping the triggers as thirteen copies.** Rejected: the bodies are identical, and
  thirteen copies of a rule is thirteen places to miss when a table is added.

## References

- [Plan §7.31](../plan/implementation-plan.md) — multi-hub, Postgres, and a drain
- [Plan §8](../plan/implementation-plan.md) — the store and migrations
- [docs/operations/backup-and-restore.md](../operations/backup-and-restore.md)
- [ADR 0006](0006-shared-core-and-store-crates.md) — why the store is one crate
