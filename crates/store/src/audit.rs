//! The append-only audit log with a SHA-256 hash chain.
//!
//! Each row holds the hash of the row before it. A change to any row breaks the
//! chain at that row, and [`verify_chain`] reports the first broken row.
//!
//! The table rejects `UPDATE` and `DELETE` with a trigger. The trigger is a
//! guard, not the detection: an attacker with database access can drop it. The
//! chain is the detection.

use aerie_core::{AerieError, Result, hash, now_unix};

use crate::term;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{AnyPool, Row};

/// The hash format of a row that names no term.
///
/// Rows written before the term columns existed carry this, and it is what a
/// process without a term still writes.
pub const FORMAT_TERMLESS: i64 = 1;

/// The hash format of a row that names the term that wrote it.
pub const FORMAT_TERM: i64 = 2;

/// The format an export written before the term columns carries.
const fn termless_format() -> i64 {
    FORMAT_TERMLESS
}

/// One audit row, as an export carries it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AuditRow {
    /// The row identifier. Rows are numbered in order.
    pub id: i64,
    /// When the row was written, in Unix seconds.
    pub ts: i64,
    /// Who asked, when a person asked.
    pub actor_user_id: Option<String>,
    /// The machine, when the action belongs to one.
    pub machine_id: Option<String>,
    /// The action name.
    pub action: String,
    /// The term that wrote the row, when a hub wrote it.
    ///
    /// An export written before the term columns existed has no such field, and
    /// reads back as a termless row rather than as a parse error.
    #[serde(default)]
    pub hub_id: Option<String>,
    /// The term number, when a hub wrote the row.
    #[serde(default)]
    pub epoch: Option<i64>,
    /// Which hash the row carries: [`FORMAT_TERMLESS`] or [`FORMAT_TERM`].
    #[serde(default = "termless_format")]
    pub format: i64,
    /// The detail, as the JSON text that the chain hashes.
    pub detail_json: String,
    /// The hash of the row before this one.
    pub prev_hash: String,
    /// The hash of this row.
    pub hash: String,
}

/// Reads the audit rows after one identifier, in order.
///
/// `after` is exclusive, so a caller that exports repeatedly passes the last
/// identifier of the previous export and never writes a row twice.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when `limit` is outside `1..=100_000`, and a
/// storage error when the query fails.
pub async fn rows_after(pool: &AnyPool, after: i64, limit: i64) -> Result<Vec<AuditRow>> {
    if !(1..=100_000).contains(&limit) {
        return Err(AerieError::Invalid(format!(
            "a read of {limit} audit rows is outside 1..=100000"
        )));
    }
    let rows = sqlx::query(
        "SELECT id, ts, actor_user_id, machine_id, action, detail_json, prev_hash, hash, \
         hub_id, epoch, format FROM audit_events WHERE id > $1 ORDER BY id ASC LIMIT $2",
    )
    .bind(after)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(row_to_audit(row)?);
    }
    Ok(out)
}

/// Checks the chain of a list of rows.
///
/// The first row must link to the hash the caller expects, which is the genesis
/// hash for a full export and the last hash of the previous one for a partial
/// export.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a detail is not JSON or a hash does not
/// match.
pub fn check_rows(rows: &[AuditRow], expected_prev: &str) -> Result<()> {
    let mut expected = expected_prev.to_owned();
    for row in rows {
        let detail: Value = serde_json::from_str(&row.detail_json).map_err(|e| {
            AerieError::Storage(format!(
                "audit row {} holds invalid detail JSON: {e}",
                row.id
            ))
        })?;
        let recomputed = row_hash_for(
            row.format,
            row.id,
            row.ts,
            row.actor_user_id.as_deref(),
            row.machine_id.as_deref(),
            &row.action,
            &detail,
            &row.prev_hash,
            row.hub_id.as_deref(),
            row.epoch,
        )?;
        if row.prev_hash != expected {
            return Err(AerieError::Storage(format!(
                "audit row {} does not link to the row before it",
                row.id
            )));
        }
        if recomputed != row.hash {
            return Err(AerieError::Storage(format!(
                "audit row {} does not match its own hash",
                row.id
            )));
        }
        expected.clone_from(&row.hash);
    }
    Ok(())
}

/// The result of a chain check.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AuditVerification {
    /// The number of rows that were checked.
    pub count: i64,
    /// True when every row matches its hash and links to the row before it.
    pub ok: bool,
    /// The identifier of the first bad row.
    pub first_bad_id: Option<i64>,
    /// The hash of the last row.
    pub head_hash: String,
}

/// The advisory lock that serialises appends on PostgreSQL.
///
/// Any constant works as long as every writer uses the same one. It spells `aer`
/// in ASCII.
const APPEND_LOCK: i64 = 0x6165_7269;

/// Appends one audit row and returns its hash.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the insert fails, and
/// [`AerieError::Invalid`] when the detail cannot be written as JSON.
pub async fn append_audit(
    pool: &AnyPool,
    actor_user_id: Option<&str>,
    machine_id: Option<&str>,
    action: &str,
    detail: &Value,
) -> Result<String> {
    let current = term::current();
    append_audit_with_term(
        pool,
        actor_user_id,
        machine_id,
        action,
        detail,
        current.as_ref(),
    )
    .await
}

/// Appends one audit row for a named term, or for none.
///
/// The term is a parameter and not a read of the process slot so that a test can
/// say which term it means without racing every other test in the same process:
/// the slot is one per process, and a test binary runs its tests at once.
async fn append_audit_with_term(
    pool: &AnyPool,
    actor_user_id: Option<&str>,
    machine_id: Option<&str>,
    action: &str,
    detail: &Value,
    term: Option<&term::Term>,
) -> Result<String> {
    if action.is_empty() {
        return Err(AerieError::Invalid("empty audit action".to_owned()));
    }
    // The chain is read and then written, so the transaction takes the write lock
    // first. A deferred transaction reads a snapshot and upgrades on the insert,
    // and SQLite refuses that upgrade with "database is locked" the moment another
    // process commits in between — a failure the busy timeout does not retry. The
    // hub's serving process and its command line are two writers, so this is not a
    // theoretical race.
    use sqlx::Connection as _;
    let mut conn = pool.acquire().await?;
    let mut tx = match crate::pool::dialect() {
        crate::pool::Dialect::Sqlite => conn.begin_with("BEGIN IMMEDIATE").await?,
        crate::pool::Dialect::Postgres => {
            // PostgreSQL has no `BEGIN IMMEDIATE`, and a transaction that reads
            // the head and then inserts has to be serialised against another
            // writer or two rows claim one identifier. An advisory lock is the
            // same guarantee: taken for the transaction, released at the commit.
            let mut tx = conn.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(APPEND_LOCK)
                .execute(&mut *tx)
                .await?;
            tx
        }
    };
    let row_hash =
        append_audit_within(&mut tx, actor_user_id, machine_id, action, detail, term).await?;
    tx.commit().await?;
    Ok(row_hash)
}

/// Appends one audit row inside a transaction the caller already owns.
///
/// The caller has taken the write lock and read the row it is changing, and the
/// audit row commits with that change or not at all. It is the shape a switch
/// needs: a settings change with no record of who made it would be worse than no
/// change.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty action or a detail that cannot be
/// JSON, and [`AerieError::Storage`] when the row cannot be written.
pub(crate) async fn append_audit_in_transaction(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    actor_user_id: Option<&str>,
    machine_id: Option<&str>,
    action: &str,
    detail: &Value,
) -> Result<String> {
    // The caller's transaction may not have taken the chain lock yet. On
    // PostgreSQL the advisory lock is reentrant for one transaction, so taking it
    // here serialises this append with every other writer.
    if crate::pool::dialect() == crate::pool::Dialect::Postgres {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(APPEND_LOCK)
            .execute(&mut **tx)
            .await?;
    }
    let current = term::current();
    append_audit_within(
        tx,
        actor_user_id,
        machine_id,
        action,
        detail,
        current.as_ref(),
    )
    .await
}

/// Appends one row to the chain using a transaction the caller owns.
async fn append_audit_within(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    actor_user_id: Option<&str>,
    machine_id: Option<&str>,
    action: &str,
    detail: &Value,
    term: Option<&term::Term>,
) -> Result<String> {
    if action.is_empty() {
        return Err(AerieError::Invalid("empty audit action".to_owned()));
    }
    let head: Option<(i64, String)> =
        sqlx::query_as("SELECT id, hash FROM audit_events ORDER BY id DESC LIMIT 1")
            .fetch_optional(&mut **tx)
            .await?;
    let (next_id, prev_hash) = match head {
        Some((id, head_hash)) => (id + 1, head_hash),
        None => (1, hash::genesis_hash()),
    };
    let ts = now_unix();
    let detail_json = serde_json::to_string(detail)
        .map_err(|e| AerieError::Invalid(format!("audit detail: {e}")))?;
    // A hub that serves names its term on every row it writes, and the term is
    // inside the hash: an operating hub's actions cannot be reassigned to
    // another term after the fact. A process that holds no term writes the older
    // format, so a chain that began before the term columns existed still
    // verifies.
    let (format, hub_id, epoch) = match term {
        Some(term) => (FORMAT_TERM, Some(term.hub_id.as_str()), Some(term.epoch)),
        None => (FORMAT_TERMLESS, None, None),
    };
    let row_hash = row_hash_for(
        format,
        next_id,
        ts,
        actor_user_id,
        machine_id,
        action,
        detail,
        &prev_hash,
        hub_id,
        epoch,
    )?;
    sqlx::query(
        "INSERT INTO audit_events (id, ts, actor_user_id, machine_id, action, detail_json, \
         prev_hash, hash, hub_id, epoch, format) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(next_id)
    .bind(ts)
    .bind(actor_user_id)
    .bind(machine_id)
    .bind(action)
    .bind(detail_json)
    .bind(&prev_hash)
    .bind(&row_hash)
    .bind(hub_id)
    .bind(epoch)
    .bind(format)
    .execute(&mut **tx)
    .await?;
    Ok(row_hash)
}

/// Verifies the chain from the first row to the last.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn verify_chain(pool: &AnyPool) -> Result<AuditVerification> {
    let rows = sqlx::query(
        "SELECT id, ts, actor_user_id, machine_id, action, detail_json, prev_hash, hash, \
         hub_id, epoch, format FROM audit_events ORDER BY id ASC",
    )
    .fetch_all(pool)
    .await?;

    let mut expected_prev = hash::genesis_hash();
    let mut first_bad_id = None;
    let mut head_hash = expected_prev.clone();
    let mut count = 0i64;

    for row in &rows {
        count += 1;
        let id: i64 = row.try_get("id")?;
        let ts: i64 = row.try_get("ts")?;
        let actor: Option<String> = row.try_get("actor_user_id")?;
        let machine: Option<String> = row.try_get("machine_id")?;
        let action: String = row.try_get("action")?;
        let detail_json: String = row.try_get("detail_json")?;
        let prev_hash: String = row.try_get("prev_hash")?;
        let stored_hash: String = row.try_get("hash")?;

        let hub_id: Option<String> = row.try_get("hub_id")?;
        let epoch: Option<i64> = row.try_get("epoch")?;
        let format: i64 = row.try_get("format")?;
        // A row whose hash cannot be recomputed is a bad row, not a failed
        // check: an operator wants the report that names it, and a row that
        // claims a term it does not carry is exactly what this is for.
        let matches = match serde_json::from_str::<Value>(&detail_json) {
            Ok(detail) => row_hash_for(
                format,
                id,
                ts,
                actor.as_deref(),
                machine.as_deref(),
                &action,
                &detail,
                &prev_hash,
                hub_id.as_deref(),
                epoch,
            )
            .is_ok_and(|recomputed| recomputed == stored_hash),
            Err(_) => false,
        };

        if (prev_hash != expected_prev || !matches) && first_bad_id.is_none() {
            first_bad_id = Some(id);
        }
        expected_prev = stored_hash.clone();
        head_hash = stored_hash;
    }

    Ok(AuditVerification {
        count,
        ok: first_bad_id.is_none(),
        first_bad_id,
        head_hash,
    })
}

/// Recomputes the hash of one row, in the format the row declares.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the format is unknown, or when a row
/// claims a term and does not name one — a row cannot claim the stronger format
/// and then leave the columns it hashes empty.
#[allow(clippy::too_many_arguments)]
fn row_hash_for(
    format: i64,
    id: i64,
    ts: i64,
    actor_user_id: Option<&str>,
    machine_id: Option<&str>,
    action: &str,
    detail: &Value,
    prev_hash: &str,
    hub_id: Option<&str>,
    epoch: Option<i64>,
) -> Result<String> {
    match format {
        FORMAT_TERMLESS => row_hash(id, ts, actor_user_id, machine_id, action, detail, prev_hash),
        FORMAT_TERM => {
            let Some(hub_id) = hub_id else {
                return Err(AerieError::Storage(format!(
                    "audit row {id} claims a term and names no hub"
                )));
            };
            let Some(epoch) = epoch else {
                return Err(AerieError::Storage(format!(
                    "audit row {id} claims a term and names no epoch"
                )));
            };
            row_hash_term(
                id,
                ts,
                actor_user_id,
                machine_id,
                action,
                detail,
                prev_hash,
                hub_id,
                epoch,
            )
        }
        other => Err(AerieError::Storage(format!(
            "audit row {id} declares hash format {other}, which this build does not know"
        ))),
    }
}

/// The hash of a row that names no term.
fn row_hash(
    id: i64,
    ts: i64,
    actor_user_id: Option<&str>,
    machine_id: Option<&str>,
    action: &str,
    detail: &Value,
    prev_hash: &str,
) -> Result<String> {
    aerie_core::canonical::canonical_sha256_hex(&json!({
        "id": id,
        "ts": ts,
        "actor_user_id": actor_user_id,
        "machine_id": machine_id,
        "action": action,
        "detail": detail,
        "prev_hash": prev_hash,
    }))
}

/// The hash of a row that names the term that wrote it.
#[allow(clippy::too_many_arguments)]
fn row_hash_term(
    id: i64,
    ts: i64,
    actor_user_id: Option<&str>,
    machine_id: Option<&str>,
    action: &str,
    detail: &Value,
    prev_hash: &str,
    hub_id: &str,
    epoch: i64,
) -> Result<String> {
    aerie_core::canonical::canonical_sha256_hex(&json!({
        "id": id,
        "ts": ts,
        "actor_user_id": actor_user_id,
        "machine_id": machine_id,
        "action": action,
        "detail": detail,
        "prev_hash": prev_hash,
        "hub_id": hub_id,
        "epoch": epoch,
        "format": FORMAT_TERM,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    #[tokio::test]
    async fn concurrent_appends_from_two_pools_keep_one_chain() {
        // The hub's serving process and its command line are two writers on one
        // file. A deferred transaction reads the chain head and then upgrades to a
        // write, and SQLite refuses that upgrade the moment the other writer
        // commits in between — "database is locked", which the busy timeout does
        // not retry. `BEGIN IMMEDIATE` takes the lock first, so the second writer
        // waits instead of failing.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aerie.db");
        let first = Store::open(&path).await.unwrap();
        let second = Store::open(&path).await.unwrap();

        let mut tasks = Vec::new();
        for writer in 0..2 {
            let pool = if writer == 0 {
                first.pool().clone()
            } else {
                second.pool().clone()
            };
            for index in 0..8 {
                let pool = pool.clone();
                tasks.push(tokio::spawn(async move {
                    append_audit(&pool, None, None, "test.append", &json!({"n": index})).await
                }));
            }
        }
        for task in tasks {
            task.await.unwrap().expect("every append must land");
        }

        let report = verify_chain(first.pool()).await.unwrap();
        assert!(report.ok, "{report:?}");
        assert_eq!(report.count, 16, "every row is in the chain");
        first.close().await;
        second.close().await;
    }

    #[tokio::test]
    async fn appends_a_linked_chain() {
        let store = Store::open_memory().await.unwrap();
        let first = append_audit(
            store.pool(),
            Some("u1"),
            None,
            "setup.complete",
            &json!({"step": "owner"}),
        )
        .await
        .unwrap();
        let second = append_audit(store.pool(), None, Some("m1"), "job.start", &json!({}))
            .await
            .unwrap();
        assert_ne!(first, second);
        let report = verify_chain(store.pool()).await.unwrap();
        assert!(report.ok);
        assert_eq!(report.count, 2);
        assert_eq!(report.head_hash, second);
        store.close().await;
    }

    #[tokio::test]
    async fn empty_chain_verifies() {
        let store = Store::open_memory().await.unwrap();
        let report = verify_chain(store.pool()).await.unwrap();
        assert!(report.ok);
        assert_eq!(report.count, 0);
        assert_eq!(report.head_hash, aerie_core::hash::genesis_hash());
        store.close().await;
    }

    #[tokio::test]
    async fn tampering_is_detected() {
        let store = Store::open_memory().await.unwrap();
        append_audit(store.pool(), None, None, "a", &json!({"x": 1}))
            .await
            .unwrap();
        append_audit(store.pool(), None, None, "b", &json!({"x": 2}))
            .await
            .unwrap();
        // An attacker with database access can drop the guard trigger.
        sqlx::query("DROP TRIGGER audit_events_no_update")
            .execute(store.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE audit_events SET detail_json = '{\"x\":9}' WHERE id = 1")
            .execute(store.pool())
            .await
            .unwrap();
        let report = verify_chain(store.pool()).await.unwrap();
        assert!(!report.ok);
        assert_eq!(report.first_bad_id, Some(1));
        store.close().await;
    }

    /// A term for the tests that write one, with no process slot involved.
    fn hub_term(hub_id: &str, epoch: i64) -> term::Term {
        term::Term {
            hub_id: hub_id.to_owned(),
            epoch,
        }
    }

    #[tokio::test]
    async fn a_row_from_a_hub_names_its_term() {
        let store = Store::open_memory().await.unwrap();
        let term = hub_term("hub-a", 4);
        append_audit_with_term(
            store.pool(),
            None,
            None,
            "job.start",
            &json!({"x": 1}),
            Some(&term),
        )
        .await
        .unwrap();
        let rows = rows_after(store.pool(), 0, 10).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].hub_id.as_deref(), Some("hub-a"));
        assert_eq!(rows[0].epoch, Some(4));
        assert_eq!(rows[0].format, FORMAT_TERM);

        append_audit(store.pool(), None, None, "job.exit", &json!({"x": 2}))
            .await
            .unwrap();
        let rows = rows_after(store.pool(), 0, 10).await.unwrap();
        assert_eq!(rows[1].hub_id, None, "a termless write claimed a term");
        assert_eq!(rows[1].epoch, None);
        assert_eq!(rows[1].format, FORMAT_TERMLESS);

        // The two formats live in one chain, and each row is checked in its own.
        let report = verify_chain(store.pool()).await.unwrap();
        assert!(report.ok, "{report:?}");
        assert_eq!(report.count, 2);
        store.close().await;
    }

    #[tokio::test]
    async fn a_term_cannot_be_reassigned_without_breaking_the_chain() {
        let store = Store::open_memory().await.unwrap();
        let term = hub_term("hub-a", 1);
        append_audit_with_term(
            store.pool(),
            None,
            None,
            "job.start",
            &json!({}),
            Some(&term),
        )
        .await
        .unwrap();
        sqlx::query("DROP TRIGGER audit_events_no_update")
            .execute(store.pool())
            .await
            .unwrap();
        // The term is inside the hash, so moving an action to another term is
        // tampering and not bookkeeping.
        sqlx::query("UPDATE audit_events SET epoch = 2 WHERE id = 1")
            .execute(store.pool())
            .await
            .unwrap();
        let report = verify_chain(store.pool()).await.unwrap();
        assert!(!report.ok);
        assert_eq!(report.first_bad_id, Some(1));
        store.close().await;
    }

    #[tokio::test]
    async fn a_row_that_claims_a_term_and_names_none_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let term = hub_term("hub-a", 2);
        append_audit_with_term(
            store.pool(),
            None,
            None,
            "job.start",
            &json!({}),
            Some(&term),
        )
        .await
        .unwrap();
        sqlx::query("DROP TRIGGER audit_events_no_update")
            .execute(store.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE audit_events SET hub_id = NULL WHERE id = 1")
            .execute(store.pool())
            .await
            .unwrap();
        let report = verify_chain(store.pool()).await.unwrap();
        assert!(!report.ok, "a row claimed format 2 and named no hub");
        store.close().await;
    }

    #[tokio::test]
    async fn update_and_delete_are_refused() {
        let store = Store::open_memory().await.unwrap();
        append_audit(store.pool(), None, None, "a", &json!({}))
            .await
            .unwrap();
        assert!(
            sqlx::query("UPDATE audit_events SET action = 'b' WHERE id = 1")
                .execute(store.pool())
                .await
                .is_err()
        );
        assert!(
            sqlx::query("DELETE FROM audit_events WHERE id = 1")
                .execute(store.pool())
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn empty_action_is_refused() {
        let store = Store::open_memory().await.unwrap();
        assert!(
            append_audit(store.pool(), None, None, "", &json!({}))
                .await
                .is_err()
        );
        store.close().await;
    }
}

/// One audit row in a team's export, with the visibility that admitted it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamAuditRow {
    /// The row itself, with the chain fields an export keeps.
    pub row: AuditRow,
    /// `team` for a team action, `project` for a project action.
    pub visibility: String,
}

/// Exports the audit rows that belong to one team and its shared projects.
///
/// The filter is the design's own rule for a team export (§7.45.10): only `team` and `project`
/// records. A row is included when it is a team action that names this team, or a project action
/// that names one of the team's projects. Private rows and every other action stay out, however
/// they were asked for.
///
/// The chain fields travel with each row, so the reader can verify what the export contains.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for an unknown team, [`AerieError::Invalid`] for a limit
/// outside `1..=100_000`, and [`AerieError::Storage`] when a query fails.
pub async fn export_for_team(
    pool: &AnyPool,
    team: &str,
    limit: i64,
) -> Result<(String, Vec<TeamAuditRow>)> {
    if !(1..=100_000).contains(&limit) {
        return Err(AerieError::Invalid(format!(
            "an export of {limit} audit rows is outside 1..=100000"
        )));
    }
    let team_id = crate::teams::resolve(pool, team).await?;
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM teams WHERE id = $1")
        .bind(&team_id)
        .fetch_optional(pool)
        .await?;
    let Some(name) = name else {
        return Err(AerieError::NotFound(format!("team {team:?}")));
    };
    let projects = sqlx::query("SELECT id, name FROM projects WHERE team_id = $1")
        .bind(&team_id)
        .fetch_all(pool)
        .await?;
    let mut keys: Vec<String> = vec![team_id.clone(), name.clone()];
    for project in &projects {
        keys.push(project.try_get::<String, _>("id")?);
        keys.push(project.try_get::<String, _>("name")?);
    }
    let rows = sqlx::query(
        "SELECT id, ts, actor_user_id, machine_id, action, detail_json, prev_hash, hash, \
         hub_id, epoch, format FROM audit_events \
         WHERE action LIKE 'team.%' OR action LIKE 'project.%' \
         ORDER BY id ASC LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::new();
    for row in &rows {
        let visibility = if row.try_get::<String, _>("action")?.starts_with("team.") {
            "team"
        } else {
            "project"
        };
        let detail: Value =
            serde_json::from_str(&row.try_get::<String, _>("detail_json")?).unwrap_or(Value::Null);
        if !mentions(&detail, &keys) {
            continue;
        }
        out.push(TeamAuditRow {
            row: row_to_audit(row)?,
            visibility: visibility.to_owned(),
        });
    }
    Ok((name, out))
}

/// True when any string in the value equals one of the keys.
///
/// The detail is written by the action and its shape varies; looking at the values rather than a
/// fixed path is what lets one export cover team actions and project actions without a second
/// schema of what each action carries.
fn mentions(value: &Value, keys: &[String]) -> bool {
    match value {
        Value::String(text) => keys.iter().any(|key| key == text),
        Value::Array(items) => items.iter().any(|item| mentions(item, keys)),
        Value::Object(fields) => fields.values().any(|field| mentions(field, keys)),
        _ => false,
    }
}

/// Reads one audit row from a query row.
fn row_to_audit(row: &sqlx::any::AnyRow) -> Result<AuditRow> {
    Ok(AuditRow {
        id: row.try_get("id")?,
        ts: row.try_get("ts")?,
        actor_user_id: row.try_get("actor_user_id")?,
        machine_id: row.try_get("machine_id")?,
        action: row.try_get("action")?,
        hub_id: row.try_get("hub_id")?,
        epoch: row.try_get("epoch")?,
        format: row.try_get("format")?,
        detail_json: row.try_get("detail_json")?,
        prev_hash: row.try_get("prev_hash")?,
        hash: row.try_get("hash")?,
    })
}

#[cfg(test)]
mod team_export_tests {
    use super::*;
    use crate::pool::Store;

    #[tokio::test]
    async fn a_team_export_carries_only_its_team_and_project_rows() {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let owner = owner.user_id.to_string();
        let team = crate::teams::create(store.pool(), "Lab", "lab", &owner)
            .await
            .unwrap();
        let other = crate::teams::create(store.pool(), "Other", "other", &owner)
            .await
            .unwrap();
        let project = crate::projects::create(store.pool(), "release")
            .await
            .unwrap();
        let elsewhere = crate::projects::create(store.pool(), "private")
            .await
            .unwrap();
        crate::teams::share_project(store.pool(), &project.id, &team)
            .await
            .unwrap();
        crate::teams::share_project(store.pool(), &elsewhere.id, &other)
            .await
            .unwrap();

        for (action, detail) in [
            (
                "team.role.granted",
                json!({"team": "Lab", "role": "reviewer"}),
            ),
            (
                "project.shared",
                json!({"project": project.name, "project_id": project.id, "team_id": team}),
            ),
            (
                "team.role.granted",
                json!({"team": "Other", "role": "reviewer"}),
            ),
            (
                "project.visibility",
                json!({"project": elsewhere.name, "project_id": elsewhere.id}),
            ),
            ("job.run", json!({"team": "Lab"})),
        ] {
            append_audit(store.pool(), Some(&owner), None, action, &detail)
                .await
                .unwrap();
        }

        let (name, rows) = export_for_team(store.pool(), "Lab", 100).await.unwrap();
        assert_eq!(name, "Lab");
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].row.action, "team.role.granted");
        assert_eq!(rows[0].visibility, "team");
        assert_eq!(rows[1].row.action, "project.shared");
        assert_eq!(rows[1].visibility, "project");
        // The chain fields travel, so the export can be verified.
        assert!(!rows[0].row.hash.is_empty());
        assert!(!rows[0].row.prev_hash.is_empty());

        assert!(export_for_team(store.pool(), "nope", 100).await.is_err());
        assert!(export_for_team(store.pool(), "Lab", 0).await.is_err());
        store.close().await;
    }
}
