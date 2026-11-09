//! The unknown-failure lane.
//!
//! The set of process states is closed. The set of failure types is open, so a
//! new failure type is data in `failure_catalog`, not a change to code.
//!
//! A case moves through four stages, in one direction only: `frozen`,
//! `snapshotted`, `triaged`, and `promoted`. [`Stage::next`] is the whole
//! transition table. A case never leaves the lane on a timer, so no function
//! here reads a clock for a deadline.
//!
//! Only the owner's command path moves a case. Every move writes one audit row
//! that names the case and the new stage. The audit row never holds the detail
//! text.
//!
//! [`enter`] stops the machine that the case names, through
//! [`crate::fleet::hold_machine`], and it does nothing to a machine that the
//! case does not name. A case holds one subject, so a global hold would stop
//! unrelated work, and the lane leaves unrelated work alone. A case without a
//! machine is a case whose process is already stopped, or one that no machine
//! runs.
//!
//! The freeze mechanics are not in this module. The caller stops the
//! processes, verifies the stop, and passes the bundle hash to [`snapshot`].

use aerie_core::{AerieError, Result, now_unix};
use serde_json::json;
use sqlx::{Any, AnyPool, Row, Transaction};

use crate::audit::append_audit;
use crate::fleet;

/// Why a case entered the lane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    /// A check found that a stated invariant does not hold.
    InvariantViolation,
    /// An event arrived that no state accepts.
    UnmodeledEvent,
    /// A stored value or a message failed its schema.
    SchemaFailure,
    /// A claim does not match the evidence for it.
    ClaimEvidenceMismatch,
    /// An anomaly score passed its threshold.
    AnomalyScore,
    /// An event that the state expects did not arrive.
    MissingEvent,
    /// The hub and the user interface show different states.
    HubUiDivergence,
    /// A bot reported that it is confused.
    BotConfusion,
}

impl Reason {
    /// Every reason that the schema accepts.
    pub const ALL: [Self; 8] = [
        Self::InvariantViolation,
        Self::UnmodeledEvent,
        Self::SchemaFailure,
        Self::ClaimEvidenceMismatch,
        Self::AnomalyScore,
        Self::MissingEvent,
        Self::HubUiDivergence,
        Self::BotConfusion,
    ];

    /// Returns the stored name of the reason.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvariantViolation => "invariant_violation",
            Self::UnmodeledEvent => "unmodeled_event",
            Self::SchemaFailure => "schema_failure",
            Self::ClaimEvidenceMismatch => "claim_evidence_mismatch",
            Self::AnomalyScore => "anomaly_score",
            Self::MissingEvent => "missing_event",
            Self::HubUiDivergence => "hub_ui_divergence",
            Self::BotConfusion => "bot_confusion",
        }
    }

    /// Returns the reason for a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] for a name that the schema does not
    /// allow, which means that the row was edited by hand.
    pub fn from_stored(stored: &str) -> Result<Self> {
        match stored {
            "invariant_violation" => Ok(Self::InvariantViolation),
            "unmodeled_event" => Ok(Self::UnmodeledEvent),
            "schema_failure" => Ok(Self::SchemaFailure),
            "claim_evidence_mismatch" => Ok(Self::ClaimEvidenceMismatch),
            "anomaly_score" => Ok(Self::AnomalyScore),
            "missing_event" => Ok(Self::MissingEvent),
            "hub_ui_divergence" => Ok(Self::HubUiDivergence),
            "bot_confusion" => Ok(Self::BotConfusion),
            other => Err(AerieError::Integrity(format!(
                "the unclassified reason {other} is not one that the schema allows"
            ))),
        }
    }
}

/// The stage of one case.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    /// The processes are stopped, and no decision is made yet.
    Frozen,
    /// The bundle is hashed and stored.
    Snapshotted,
    /// The cause, the remedy, and the model family are recorded.
    Triaged,
    /// The failure type is in the catalog.
    Promoted,
}

impl Stage {
    /// Every stage, in the order that a case moves through them.
    pub const ALL: [Self; 4] = [
        Self::Frozen,
        Self::Snapshotted,
        Self::Triaged,
        Self::Promoted,
    ];

    /// Returns the stored name of the stage.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Frozen => "frozen",
            Self::Snapshotted => "snapshotted",
            Self::Triaged => "triaged",
            Self::Promoted => "promoted",
        }
    }

    /// Returns the stage for a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] for a name that the schema does not
    /// allow, which means that the row was edited by hand.
    pub fn from_stored(stored: &str) -> Result<Self> {
        match stored {
            "frozen" => Ok(Self::Frozen),
            "snapshotted" => Ok(Self::Snapshotted),
            "triaged" => Ok(Self::Triaged),
            "promoted" => Ok(Self::Promoted),
            other => Err(AerieError::Integrity(format!(
                "the unclassified stage {other} is not one that the schema allows"
            ))),
        }
    }

    /// Returns the stage that follows this one.
    ///
    /// Only forward moves exist, so `promoted` returns `None`.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        match self {
            Self::Frozen => Some(Self::Snapshotted),
            Self::Snapshotted => Some(Self::Triaged),
            Self::Triaged => Some(Self::Promoted),
            Self::Promoted => None,
        }
    }
}

/// One case in the unknown-failure lane.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Case {
    /// The case identifier.
    pub id: String,
    /// The project that owns the case.
    pub project: String,
    /// What stopped: a task identifier, a workflow identifier, or a short note.
    pub subject: String,
    /// Why the case entered the lane.
    pub reason: Reason,
    /// A short note of what stopped. It is never copied into an audit row.
    pub detail: String,
    /// The stage that the case is in now.
    pub stage: Stage,
    /// The hash of the snapshot bundle, in hex, once one is taken.
    pub bundle_hash: Option<String>,
    /// The cause that triage proposed.
    pub triage_cause: Option<String>,
    /// The remedy that triage proposed.
    pub triage_remedy: Option<String>,
    /// The model family that triage used. It is not in the bundle.
    pub triage_family: Option<String>,
    /// When the case entered the lane, in Unix seconds.
    pub created_at: i64,
    /// When the case last changed stage, in Unix seconds.
    pub updated_at: i64,
}

/// The columns that [`Case`] needs, in the order of [`case_from_row`].
const COLUMNS: &str = "id, project, subject, reason, detail, stage, bundle_hash, \
                       triage_cause, triage_remedy, triage_family, created_at, updated_at";

/// The stage name that a case must hold before a step applies.
fn require_stage(id: &str, current: Stage, expected: Stage) -> Result<()> {
    if current == expected {
        return Ok(());
    }
    Err(AerieError::Invalid(format!(
        "case {id} is {}; this step needs {}",
        current.as_str(),
        expected.as_str()
    )))
}

/// Reads the stage of one case inside a transaction.
async fn stage_of(tx: &mut Transaction<'_, Any>, id: &str) -> Result<Stage> {
    let stored: Option<String> =
        sqlx::query_scalar("SELECT stage FROM unclassified_case WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?;
    let stored = stored.ok_or_else(|| AerieError::NotFound(format!("unclassified case {id}")))?;
    Stage::from_stored(&stored)
}

/// Reports the case after a committed stage change.
async fn reload(pool: &AnyPool, id: &str) -> Result<Case> {
    get(pool, id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("unclassified case {id}")))
}

fn case_from_row(row: &sqlx::any::AnyRow) -> Result<Case> {
    Ok(Case {
        id: row.try_get("id")?,
        project: row.try_get("project")?,
        subject: row.try_get("subject")?,
        reason: Reason::from_stored(&row.try_get::<String, _>("reason")?)?,
        detail: row.try_get("detail")?,
        stage: Stage::from_stored(&row.try_get::<String, _>("stage")?)?,
        bundle_hash: row.try_get("bundle_hash")?,
        triage_cause: row.try_get("triage_cause")?,
        triage_remedy: row.try_get("triage_remedy")?,
        triage_family: row.try_get("triage_family")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Records a new case at the `frozen` stage, holds the named machine, asks the
/// machine's running jobs to stop through the freeze path, and writes one audit
/// row.
///
/// The audit row holds the case identifier, the project, the subject, and the
/// reason. It never holds the detail text.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the project, the subject, or the
/// detail is empty, and [`AerieError::Storage`] when a write fails.
pub async fn enter(
    pool: &AnyPool,
    project: &str,
    subject: &str,
    machine: Option<&str>,
    reason: Reason,
    detail: &str,
) -> Result<Case> {
    let project = project.trim();
    if project.is_empty() {
        return Err(AerieError::Invalid(
            "an unclassified case needs a project".to_owned(),
        ));
    }
    let subject = subject.trim();
    if subject.is_empty() {
        return Err(AerieError::Invalid(
            "an unclassified case needs a subject".to_owned(),
        ));
    }
    let detail = detail.trim();
    if detail.is_empty() {
        return Err(AerieError::Invalid(
            "an unclassified case needs a detail".to_owned(),
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO unclassified_case \
             (id, project, subject, reason, detail, stage, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(&id)
    .bind(project)
    .bind(subject)
    .bind(reason.as_str())
    .bind(detail)
    .bind(Stage::Frozen.as_str())
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;
    if let Some(machine) = machine {
        fleet::hold_machine(
            pool,
            machine,
            &format!("unclassified case {id} waits for the owner"),
        )
        .await?;
        // The hold stops new work. The running work has to stop as well, and it
        // has to stop through the freeze path, because the process state is the
        // evidence that triage reads. A cancel with this reason reaches the
        // agent, which revokes egress, stops the group, verifies the stop, and
        // records the report before it kills.
        fleet::cancel_running_machine_with_reason(
            pool,
            machine,
            crate::jobs::CancelReason::Unclassified,
        )
        .await?;
    }
    append_audit(
        pool,
        None,
        None,
        "unclassified.entered",
        &json!({
            "case_id": &id,
            "project": project,
            "subject": subject,
            "reason": reason.as_str(),
            "machine": machine,
        }),
    )
    .await?;
    Ok(Case {
        id,
        project: project.to_owned(),
        subject: subject.to_owned(),
        reason,
        detail: detail.to_owned(),
        stage: Stage::Frozen,
        bundle_hash: None,
        triage_cause: None,
        triage_remedy: None,
        triage_family: None,
        created_at: now,
        updated_at: now,
    })
}

/// Moves one case from `frozen` to `snapshotted` and records the bundle hash.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the hash is empty or the case is not
/// `frozen`, [`AerieError::NotFound`] when the case does not exist, and
/// [`AerieError::Storage`] when a write fails.
pub async fn snapshot(pool: &AnyPool, id: &str, bundle_hash: &str) -> Result<Case> {
    let bundle_hash = bundle_hash.trim();
    if bundle_hash.is_empty() {
        return Err(AerieError::Invalid(
            "a snapshot needs a bundle hash".to_owned(),
        ));
    }
    let mut tx = pool.begin().await?;
    let current = stage_of(&mut tx, id).await?;
    if let Err(error) = require_stage(id, current, Stage::Frozen) {
        tx.rollback().await?;
        return Err(error);
    }
    let updated = sqlx::query(
        "UPDATE unclassified_case SET stage = $1, bundle_hash = $2, updated_at = $3 \
         WHERE id = $4 AND stage = $5",
    )
    .bind(Stage::Snapshotted.as_str())
    .bind(bundle_hash)
    .bind(now_unix())
    .bind(id)
    .bind(Stage::Frozen.as_str())
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "case {id} changed stage while the snapshot was written"
        )));
    }
    tx.commit().await?;
    append_audit(
        pool,
        None,
        None,
        "unclassified.snapshotted",
        &json!({"case_id": id, "stage": Stage::Snapshotted.as_str()}),
    )
    .await?;
    reload(pool, id).await
}

/// Moves one case from `snapshotted` to `triaged` and records the proposal.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a field is empty or the case is not
/// `snapshotted`, [`AerieError::NotFound`] when the case does not exist, and
/// [`AerieError::Storage`] when a write fails.
pub async fn triage(
    pool: &AnyPool,
    id: &str,
    cause: &str,
    remedy: &str,
    family: &str,
) -> Result<Case> {
    let cause = cause.trim();
    let remedy = remedy.trim();
    let family = family.trim();
    for (name, value) in [("cause", cause), ("remedy", remedy), ("family", family)] {
        if value.is_empty() {
            return Err(AerieError::Invalid(format!("a triage needs a {name}")));
        }
    }
    let mut tx = pool.begin().await?;
    let current = stage_of(&mut tx, id).await?;
    if let Err(error) = require_stage(id, current, Stage::Snapshotted) {
        tx.rollback().await?;
        return Err(error);
    }
    let updated = sqlx::query(
        "UPDATE unclassified_case SET stage = $1, triage_cause = $2, triage_remedy = $3, \
             triage_family = $4, updated_at = $5 \
         WHERE id = $6 AND stage = $7",
    )
    .bind(Stage::Triaged.as_str())
    .bind(cause)
    .bind(remedy)
    .bind(family)
    .bind(now_unix())
    .bind(id)
    .bind(Stage::Snapshotted.as_str())
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "case {id} changed stage while the triage was written"
        )));
    }
    tx.commit().await?;
    append_audit(
        pool,
        None,
        None,
        "unclassified.triaged",
        &json!({"case_id": id, "stage": Stage::Triaged.as_str()}),
    )
    .await?;
    reload(pool, id).await
}

/// Moves one case from `triaged` to `promoted` and adds the failure type to
/// the catalog.
///
/// The stage update and the catalog row are one transaction.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a field is empty, the case is not
/// `triaged`, or the code is already in the catalog,
/// [`AerieError::NotFound`] when the case does not exist, and
/// [`AerieError::Storage`] when a write fails.
pub async fn promote(
    pool: &AnyPool,
    id: &str,
    code: &str,
    postmortem: &str,
    recovery: &str,
    detector: &str,
) -> Result<Case> {
    let code = code.trim();
    let postmortem = postmortem.trim();
    let recovery = recovery.trim();
    let detector = detector.trim();
    for (name, value) in [
        ("code", code),
        ("postmortem", postmortem),
        ("recovery", recovery),
        ("detector", detector),
    ] {
        if value.is_empty() {
            return Err(AerieError::Invalid(format!("a promotion needs a {name}")));
        }
    }
    let mut tx = pool.begin().await?;
    let current = stage_of(&mut tx, id).await?;
    if let Err(error) = require_stage(id, current, Stage::Triaged) {
        tx.rollback().await?;
        return Err(error);
    }
    let known: Option<String> =
        sqlx::query_scalar("SELECT code FROM failure_catalog WHERE code = $1")
            .bind(code)
            .fetch_optional(&mut *tx)
            .await?;
    if known.is_some() {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "failure code {code} is already in the catalog"
        )));
    }
    let now = now_unix();
    sqlx::query(
        "INSERT INTO failure_catalog \
             (code, postmortem, recovery, detector, promoted_at, case_id) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(code)
    .bind(postmortem)
    .bind(recovery)
    .bind(detector)
    .bind(now)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    let updated = sqlx::query(
        "UPDATE unclassified_case SET stage = $1, updated_at = $2 WHERE id = $3 AND stage = $4",
    )
    .bind(Stage::Promoted.as_str())
    .bind(now)
    .bind(id)
    .bind(Stage::Triaged.as_str())
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "case {id} changed stage while the promotion was written"
        )));
    }
    tx.commit().await?;
    append_audit(
        pool,
        None,
        None,
        "unclassified.promoted",
        &json!({"case_id": id, "stage": Stage::Promoted.as_str()}),
    )
    .await?;
    reload(pool, id).await
}

/// Returns one case, when it exists.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when a stored reason or stage is not one
/// that the schema allows, and [`AerieError::Storage`] when the query fails.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Option<Case>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM unclassified_case WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(case_from_row).transpose()
}

/// Returns every case, oldest first.
///
/// Cases that entered in the same second keep their insertion order.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when a stored reason or stage is not one
/// that the schema allows, and [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool) -> Result<Vec<Case>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM unclassified_case ORDER BY created_at ASC, rowid ASC"
    )))
    .fetch_all(pool)
    .await?;
    rows.iter().map(case_from_row).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn store() -> Store {
        Store::open_memory().await.unwrap()
    }

    async fn frozen_case(pool: &AnyPool) -> Case {
        enter(
            pool,
            "lobby",
            "task-1",
            Some("m-1"),
            Reason::UnmodeledEvent,
            "an event arrived",
        )
        .await
        .unwrap()
    }

    async fn snapshotted_case(pool: &AnyPool) -> Case {
        let case = frozen_case(pool).await;
        snapshot(pool, &case.id, "a1b2").await.unwrap()
    }

    async fn triaged_case(pool: &AnyPool) -> Case {
        let case = snapshotted_case(pool).await;
        triage(pool, &case.id, "a race", "add a lock", "small")
            .await
            .unwrap()
    }

    async fn promote_case(pool: &AnyPool, case: &Case, code: &str) -> Result<Case> {
        promote(
            pool,
            &case.id,
            code,
            "a short postmortem",
            "retry",
            "a check",
        )
        .await
    }

    #[test]
    fn every_reason_round_trips_through_its_stored_name() {
        for reason in Reason::ALL {
            assert_eq!(Reason::from_stored(reason.as_str()).unwrap(), reason);
        }
        assert!(matches!(
            Reason::from_stored("not_a_reason").unwrap_err(),
            AerieError::Integrity(_)
        ));
    }

    #[test]
    fn every_stage_round_trips_and_only_moves_forward() {
        for (index, stage) in Stage::ALL.iter().enumerate() {
            assert_eq!(Stage::from_stored(stage.as_str()).unwrap(), *stage);
            assert_eq!(stage.next(), Stage::ALL.get(index + 1).copied());
        }
        assert_eq!(Stage::Promoted.next(), None);
        assert!(matches!(
            Stage::from_stored("archived").unwrap_err(),
            AerieError::Integrity(_)
        ));
    }

    #[tokio::test]
    async fn every_reason_is_accepted() {
        let store = store().await;
        for reason in Reason::ALL {
            let case = enter(store.pool(), "lobby", "task-1", None, reason, "a detail")
                .await
                .unwrap();
            assert_eq!(case.reason, reason);
            assert_eq!(case.stage, Stage::Frozen);
            assert_eq!(get(store.pool(), &case.id).await.unwrap().unwrap(), case);
        }
    }

    #[tokio::test]
    async fn a_case_starts_at_frozen() {
        let store = store().await;
        let case = frozen_case(store.pool()).await;
        assert_eq!(case.stage, Stage::Frozen);
        assert_eq!(case.stage.next(), Some(Stage::Snapshotted));
        assert!(case.bundle_hash.is_none());
        let listed = list(store.pool()).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0], case);
    }

    #[tokio::test]
    async fn enter_holds_the_named_machine_and_writes_an_audit_row() {
        let store = store().await;
        sqlx::query(
            "INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at) \
             VALUES ('m-1', 'm', 'h', 'linux', 'x86_64', '0', 'active', 0)",
        )
        .execute(store.pool())
        .await
        .unwrap();
        let case = frozen_case(store.pool()).await;
        let hold = fleet::machine_hold(store.pool(), "m-1")
            .await
            .unwrap()
            .unwrap();
        assert!(hold.reason.contains(&case.id));
        assert!(
            fleet::hold(store.pool()).await.unwrap().is_none(),
            "a case holds one machine and not the whole fleet"
        );
        let detail: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'unclassified.entered'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert!(detail.contains(&case.id));
        assert!(detail.contains("unmodeled_event"));
        assert!(!detail.contains("an event arrived"));
    }

    #[tokio::test]
    async fn entry_asks_the_machines_running_work_to_freeze() {
        let store = store().await;
        sqlx::query(
            "INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at) \
             VALUES ('m-1', 'm', 'h', 'linux', 'x86_64', '0', 'active', 0)",
        )
        .execute(store.pool())
        .await
        .unwrap();
        let job = uuid::Uuid::new_v4().to_string();
        crate::jobs::create_job(
            store.pool(),
            &crate::jobs::NewJob {
                machine_id: "m-1",
                conversation_id: None,
                argv: &["true".to_owned()],
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: None,
                container: None,
                secrets_json: "[]",
            },
            &job,
        )
        .await
        .unwrap();
        crate::jobs::mark_running(store.pool(), &job).await.unwrap();

        let _case = frozen_case(store.pool()).await;

        let reason: Option<String> =
            sqlx::query_scalar("SELECT cancel_reason FROM jobs WHERE id = $1")
                .bind(&job)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(
            reason.as_deref(),
            Some("unclassified"),
            "a case must stop the running work through the freeze path and not kill it"
        );
    }

    #[tokio::test]
    async fn a_case_without_a_machine_cancels_nothing() {
        let store = store().await;
        sqlx::query(
            "INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at) \
             VALUES ('m-1', 'm', 'h', 'linux', 'x86_64', '0', 'active', 0)",
        )
        .execute(store.pool())
        .await
        .unwrap();
        let job = uuid::Uuid::new_v4().to_string();
        crate::jobs::create_job(
            store.pool(),
            &crate::jobs::NewJob {
                machine_id: "m-1",
                conversation_id: None,
                argv: &["true".to_owned()],
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: None,
                container: None,
                secrets_json: "[]",
            },
            &job,
        )
        .await
        .unwrap();
        crate::jobs::mark_running(store.pool(), &job).await.unwrap();

        enter(
            store.pool(),
            "lobby",
            "task-1",
            None,
            Reason::BotConfusion,
            "a bot is confused",
        )
        .await
        .unwrap();

        let flagged: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE id = $1 AND cancel_requested = 1")
                .bind(&job)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(flagged, 0, "a case without a machine stops nothing");
    }

    #[tokio::test]
    async fn snapshot_refuses_an_empty_hash() {
        let store = store().await;
        let case = frozen_case(store.pool()).await;
        let error = snapshot(store.pool(), &case.id, "  ").await.unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert!(error.to_string().contains("bundle hash"));
        assert_eq!(
            get(store.pool(), &case.id).await.unwrap().unwrap().stage,
            Stage::Frozen
        );
    }

    #[tokio::test]
    async fn snapshot_records_the_hash_and_audits_the_new_stage() {
        let store = store().await;
        let case = frozen_case(store.pool()).await;
        let moved = snapshot(store.pool(), &case.id, "a1b2c3").await.unwrap();
        assert_eq!(moved.stage, Stage::Snapshotted);
        assert_eq!(moved.bundle_hash.as_deref(), Some("a1b2c3"));
        let audit: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_events WHERE action = 'unclassified.snapshotted'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(audit, 1);
    }

    #[tokio::test]
    async fn each_stage_change_refuses_the_wrong_current_stage_and_names_it() {
        let store = store().await;
        let case = frozen_case(store.pool()).await;
        let error = triage(store.pool(), &case.id, "a cause", "a remedy", "small")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert!(error.to_string().contains("frozen"));

        let error = promote_case(store.pool(), &case, "F-001")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert!(error.to_string().contains("frozen"));

        let snapped = snapshotted_case(store.pool()).await;
        let error = snapshot(store.pool(), &snapped.id, "ff").await.unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert!(error.to_string().contains("snapshotted"));

        let second = snapshotted_case(store.pool()).await;
        let error = promote_case(store.pool(), &second, "F-002")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert!(error.to_string().contains("snapshotted"));
    }

    #[tokio::test]
    async fn triage_refuses_an_empty_field() {
        let store = store().await;
        let case = snapshotted_case(store.pool()).await;
        for (cause, remedy, family) in [("", "a remedy", "small"), ("a cause", "", "small")] {
            let error = triage(store.pool(), &case.id, cause, remedy, family)
                .await
                .unwrap_err();
            assert!(matches!(error, AerieError::Invalid(_)));
        }
        assert_eq!(
            get(store.pool(), &case.id).await.unwrap().unwrap().stage,
            Stage::Snapshotted
        );
    }

    #[tokio::test]
    async fn promote_writes_one_catalog_row_and_refuses_a_second_code() {
        let store = store().await;
        let first = triaged_case(store.pool()).await;
        let promoted = promote_case(store.pool(), &first, "F-001").await.unwrap();
        assert_eq!(promoted.stage, Stage::Promoted);
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM failure_catalog")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(rows, 1);

        let second = triaged_case(store.pool()).await;
        let error = promote_case(store.pool(), &second, "F-001")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert!(error.to_string().contains("F-001"));
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM failure_catalog")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(rows, 1);
        assert_eq!(
            get(store.pool(), &second.id).await.unwrap().unwrap().stage,
            Stage::Triaged
        );
        assert_eq!(
            get(store.pool(), &first.id).await.unwrap().unwrap().stage,
            Stage::Promoted
        );
    }

    #[tokio::test]
    async fn a_case_row_cannot_be_deleted() {
        let store = store().await;
        let case = frozen_case(store.pool()).await;
        let result = sqlx::query("DELETE FROM unclassified_case WHERE id = $1")
            .bind(&case.id)
            .execute(store.pool())
            .await;
        assert!(result.is_err());
        assert!(get(store.pool(), &case.id).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn list_returns_oldest_first() {
        let store = store().await;
        let first = frozen_case(store.pool()).await;
        let second = enter(
            store.pool(),
            "lobby",
            "task-2",
            None,
            Reason::MissingEvent,
            "no event",
        )
        .await
        .unwrap();
        let third = enter(
            store.pool(),
            "lobby",
            "task-3",
            None,
            Reason::AnomalyScore,
            "a score",
        )
        .await
        .unwrap();
        let listed = list(store.pool()).await.unwrap();
        let ids: Vec<&str> = listed.iter().map(|case| case.id.as_str()).collect();
        assert_eq!(
            ids,
            [first.id.as_str(), second.id.as_str(), third.id.as_str()]
        );
    }

    #[tokio::test]
    async fn a_missing_case_is_not_found() {
        let store = store().await;
        assert!(get(store.pool(), "nope").await.unwrap().is_none());
        let error = snapshot(store.pool(), "nope", "ff").await.unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)));
    }
}
