//! Bot-reported gaps in the owner-signed acceptance criteria.
//!
//! A bot can report that a criterion is missing. It can never add, edit, or
//! approve one. A report is an [`Proposal`], and it holds the proposed
//! statement, both cases, and the reason that the criterion is missing.
//!
//! A proposal is a recorded state and not an error. It stays `open` until the
//! owner decides it. [`accept`] copies the proposal into `acceptance_criteria`
//! in one transaction, which makes the signed criteria hash stale, and that
//! staleness is the point: work cannot use the new criterion until the owner
//! signs the set again. [`reject`] records the decision and writes no
//! criterion.
//!
//! A proposal is decided once. The transition is `open` to `accepted` or
//! `open` to `rejected`, and no later move exists. The migration rejects
//! DELETE, so a decision keeps its history.
//!
//! The audit row for a proposal names the project, the proposed identifier,
//! and the proposal identifier. It never holds the text or the reason.

use aerie_core::{AerieError, Result, now_unix};
use serde_json::json;
use sqlx::{Any, AnyPool, Row, Transaction};

use crate::audit::append_audit;

/// The state of one criteria gap proposal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// The proposal waits for the owner.
    Open,
    /// The owner accepted the proposal and the criterion was copied.
    Accepted,
    /// The owner rejected the proposal.
    Rejected,
}

impl State {
    /// Every state that the schema accepts.
    pub const ALL: [Self; 3] = [Self::Open, Self::Accepted, Self::Rejected];

    /// Returns the stored name of the state.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
        }
    }

    /// Returns the state for a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] for a name that the schema does not
    /// allow, which means that the row was edited by hand.
    pub fn from_stored(stored: &str) -> Result<Self> {
        match stored {
            "open" => Ok(Self::Open),
            "accepted" => Ok(Self::Accepted),
            "rejected" => Ok(Self::Rejected),
            other => Err(AerieError::Integrity(format!(
                "the criteria gap state {other} is not one that the schema allows"
            ))),
        }
    }
}

/// One bot-reported gap in a project's criteria set.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Proposal {
    /// The proposal identifier.
    pub id: String,
    /// The project that the proposal belongs to.
    pub project: String,
    /// The identifier that the proposed criterion would have.
    pub proposed_id: String,
    /// The proposed statement.
    pub text: String,
    /// Why the criterion is missing.
    pub reason: String,
    /// The proposed positive case.
    pub positive_case: String,
    /// The proposed negative case.
    pub negative_case: String,
    /// The bot or tool that filed the proposal.
    pub reporter: String,
    /// The state that the proposal is in now.
    pub state: State,
    /// The user who decided the proposal, while it is open.
    pub decided_by: Option<String>,
    /// When the proposal was decided, in Unix seconds, while it is open.
    pub decided_at: Option<i64>,
    /// When the proposal was filed, in Unix seconds.
    pub created_at: i64,
}

/// The columns that [`Proposal`] needs, in the order of [`proposal_from_row`].
const COLUMNS: &str = "id, project, proposed_id, text, reason, positive_case, \
                       negative_case, reporter, state, decided_by, decided_at, created_at";

fn proposal_from_row(row: &sqlx::any::AnyRow) -> Result<Proposal> {
    Ok(Proposal {
        id: row.try_get("id")?,
        project: row.try_get("project")?,
        proposed_id: row.try_get("proposed_id")?,
        text: row.try_get("text")?,
        reason: row.try_get("reason")?,
        positive_case: row.try_get("positive_case")?,
        negative_case: row.try_get("negative_case")?,
        reporter: row.try_get("reporter")?,
        state: State::from_stored(&row.try_get::<String, _>("state")?)?,
        decided_by: row.try_get("decided_by")?,
        decided_at: row.try_get("decided_at")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Reads one proposal inside a transaction.
async fn proposal_in_tx(tx: &mut Transaction<'_, Any>, id: &str) -> Result<Proposal> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM ac_gap_proposal WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    let row = row.ok_or_else(|| AerieError::NotFound(format!("criteria gap proposal {id}")))?;
    proposal_from_row(&row)
}

/// Refuses a decision on a proposal that is not `open`.
///
/// The message names the state that the proposal holds.
fn require_open(proposal: &Proposal, decision: &str) -> Result<()> {
    if proposal.state == State::Open {
        return Ok(());
    }
    Err(AerieError::Invalid(format!(
        "criteria gap proposal {} is {}; only an open proposal can be {decision}",
        proposal.id,
        proposal.state.as_str()
    )))
}

/// Files one proposal for a missing criterion.
///
/// The call refuses an empty field, a `proposed_id` that a criterion in the
/// same project already uses, and a second open proposal for the same
/// `proposed_id`. The proposal starts in [`State::Open`].
///
/// The audit row holds the project, the proposed identifier, and the proposal
/// identifier. It never holds the text or the reason.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a refusal, and
/// [`AerieError::Storage`] when a query or a write fails.
#[allow(clippy::too_many_arguments)]
pub async fn propose(
    pool: &AnyPool,
    project: &str,
    proposed_id: &str,
    text: &str,
    positive_case: &str,
    negative_case: &str,
    reason: &str,
    reporter: &str,
) -> Result<Proposal> {
    let project = project.trim();
    let proposed_id = proposed_id.trim();
    let text = text.trim();
    let positive_case = positive_case.trim();
    let negative_case = negative_case.trim();
    let reason = reason.trim();
    let reporter = reporter.trim();
    for (name, value) in [
        ("project", project),
        ("proposed identifier", proposed_id),
        ("statement", text),
        ("positive case", positive_case),
        ("negative case", negative_case),
        ("reason", reason),
        ("reporter", reporter),
    ] {
        if value.is_empty() {
            return Err(AerieError::Invalid(format!(
                "a criteria gap proposal needs a {name}"
            )));
        }
    }
    let mut tx = pool.begin().await?;
    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM acceptance_criteria WHERE id = $1 AND project = $2")
            .bind(proposed_id)
            .bind(project)
            .fetch_optional(&mut *tx)
            .await?;
    if existing.is_some() {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "criterion {proposed_id} already exists in project {project}, so it is not missing"
        )));
    }
    let duplicate: Option<String> = sqlx::query_scalar(
        "SELECT id FROM ac_gap_proposal \
         WHERE project = $1 AND proposed_id = $2 AND state = 'open'",
    )
    .bind(project)
    .bind(proposed_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(duplicate) = duplicate {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "project {project} already has open proposal {duplicate} for criterion {proposed_id}"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO ac_gap_proposal \
             (id, project, proposed_id, text, reason, positive_case, negative_case, \
              reporter, state, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(&id)
    .bind(project)
    .bind(proposed_id)
    .bind(text)
    .bind(reason)
    .bind(positive_case)
    .bind(negative_case)
    .bind(reporter)
    .bind(State::Open.as_str())
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    append_audit(
        pool,
        None,
        None,
        "criteria.gap_proposed",
        &json!({
            "proposal_id": &id,
            "project": project,
            "proposed_id": proposed_id,
        }),
    )
    .await?;
    Ok(Proposal {
        id,
        project: project.to_owned(),
        proposed_id: proposed_id.to_owned(),
        text: text.to_owned(),
        reason: reason.to_owned(),
        positive_case: positive_case.to_owned(),
        negative_case: negative_case.to_owned(),
        reporter: reporter.to_owned(),
        state: State::Open,
        decided_by: None,
        decided_at: None,
        created_at: now,
    })
}

/// Decides an open proposal and writes the decision.
///
/// When the target is [`State::Accepted`], the call copies the proposed
/// identifier, statement, and both cases into `acceptance_criteria` in the
/// same transaction. When the target is [`State::Rejected`], it writes no
/// criterion.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the proposal does not exist,
/// [`AerieError::Invalid`] when the proposal is not open or the criteria set
/// already holds the identifier, and [`AerieError::Storage`] when a query or a
/// write fails.
async fn decide(
    pool: &AnyPool,
    proposal_id: &str,
    decided_by: &str,
    target: State,
) -> Result<Proposal> {
    let mut tx = pool.begin().await?;
    let proposal = proposal_in_tx(&mut tx, proposal_id).await?;
    if let Err(error) = require_open(&proposal, target.as_str()) {
        tx.rollback().await?;
        return Err(error);
    }
    if target == State::Accepted {
        let existing: Option<String> =
            sqlx::query_scalar("SELECT id FROM acceptance_criteria WHERE id = $1 AND project = $2")
                .bind(&proposal.proposed_id)
                .bind(&proposal.project)
                .fetch_optional(&mut *tx)
                .await?;
        if existing.is_some() {
            tx.rollback().await?;
            return Err(AerieError::Invalid(format!(
                "criterion {} already exists in project {}, so the proposal cannot be accepted",
                proposal.proposed_id, proposal.project
            )));
        }
    }
    let now = now_unix();
    let updated = sqlx::query(
        "UPDATE ac_gap_proposal SET state = $1, decided_by = $2, decided_at = $3 \
         WHERE id = $4 AND state = $5",
    )
    .bind(target.as_str())
    .bind(decided_by)
    .bind(now)
    .bind(proposal_id)
    .bind(State::Open.as_str())
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "criteria gap proposal {proposal_id} changed state while the decision was written"
        )));
    }
    if target == State::Accepted {
        sqlx::query(
            "INSERT INTO acceptance_criteria \
                 (id, project, text, positive_case, negative_case, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(&proposal.proposed_id)
        .bind(&proposal.project)
        .bind(&proposal.text)
        .bind(&proposal.positive_case)
        .bind(&proposal.negative_case)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    get(pool, proposal_id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("criteria gap proposal {proposal_id}")))
}

/// Accepts one open proposal and copies it into the criteria set.
///
/// The copy changes the criteria set, so the signed criteria hash becomes
/// stale. The owner must sign the set again before work uses the new
/// criterion. The audit row holds the project and the criterion identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the proposal does not exist,
/// [`AerieError::Invalid`] when the proposal is not open or the criteria set
/// already holds the identifier, and [`AerieError::Storage`] when a query or a
/// write fails.
pub async fn accept(pool: &AnyPool, proposal_id: &str, decided_by: &str) -> Result<Proposal> {
    let decided_by = decide_by(proposal_id, decided_by)?;
    let proposal = decide(pool, proposal_id.trim(), decided_by, State::Accepted).await?;
    append_audit(
        pool,
        None,
        None,
        "criteria.gap_accepted",
        &json!({
            "proposal_id": &proposal.id,
            "project": &proposal.project,
            "criterion_id": &proposal.proposed_id,
        }),
    )
    .await?;
    Ok(proposal)
}

/// Rejects one open proposal and writes no criterion.
///
/// The decision is recorded on the proposal. Nothing else changes.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the proposal does not exist,
/// [`AerieError::Invalid`] when the proposal is not open, and
/// [`AerieError::Storage`] when a query or a write fails.
pub async fn reject(pool: &AnyPool, proposal_id: &str, decided_by: &str) -> Result<Proposal> {
    let decided_by = decide_by(proposal_id, decided_by)?;
    decide(pool, proposal_id.trim(), decided_by, State::Rejected).await
}

/// Validates and trims the user who makes a decision.
fn decide_by<'a>(proposal_id: &str, decided_by: &'a str) -> Result<&'a str> {
    let decided_by = decided_by.trim();
    if decided_by.is_empty() {
        return Err(AerieError::Invalid(format!(
            "a decision on criteria gap proposal {proposal_id} needs a decider"
        )));
    }
    Ok(decided_by)
}

/// Lists the open proposals of one project, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn open_proposals(pool: &AnyPool, project: &str) -> Result<Vec<Proposal>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM ac_gap_proposal WHERE project = $1 AND state = $2 \
         ORDER BY created_at ASC, id ASC"
    )))
    .bind(project)
    .bind(State::Open.as_str())
    .fetch_all(pool)
    .await?;
    rows.iter().map(proposal_from_row).collect()
}

/// Returns one proposal by identifier, or `None` when it does not exist.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails, and
/// [`AerieError::Integrity`] when a stored state is not one that the schema
/// allows.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Option<Proposal>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM ac_gap_proposal WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(proposal_from_row).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::criteria::{add_criterion, criteria_hash, list_criteria};
    use crate::pool::Store;

    const PROJECT: &str = "lobby";
    const TEXT: &str = "The lobby door opens after a valid badge.";
    const POSITIVE: &str = "A valid badge opens the door.";
    const NEGATIVE: &str = "No badge keeps the door closed.";
    const REASON: &str = "No criterion covers the badge rule.";
    const REPORTER: &str = "bot-1";

    async fn store() -> Store {
        Store::open_memory().await.unwrap()
    }

    async fn file(pool: &AnyPool, id: &str) -> Proposal {
        propose(
            pool, PROJECT, id, TEXT, POSITIVE, NEGATIVE, REASON, REPORTER,
        )
        .await
        .unwrap()
    }

    fn invalid(error: AerieError, needle: &str) {
        match error {
            AerieError::Invalid(message) => {
                assert!(message.contains(needle), "expected {needle} in {message}");
            }
            other => panic!("expected an invalid error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_empty_field_is_refused() {
        let store = store().await;
        let pool = store.pool();
        let cases = [
            (
                "project", "", "AC-1", TEXT, POSITIVE, NEGATIVE, REASON, REPORTER,
            ),
            (
                "proposed identifier",
                PROJECT,
                " ",
                TEXT,
                POSITIVE,
                NEGATIVE,
                REASON,
                REPORTER,
            ),
            (
                "statement",
                PROJECT,
                "AC-1",
                "",
                POSITIVE,
                NEGATIVE,
                REASON,
                REPORTER,
            ),
            (
                "positive case",
                PROJECT,
                "AC-1",
                TEXT,
                "",
                NEGATIVE,
                REASON,
                REPORTER,
            ),
            (
                "negative case",
                PROJECT,
                "AC-1",
                TEXT,
                POSITIVE,
                "",
                REASON,
                REPORTER,
            ),
            (
                "reason", PROJECT, "AC-1", TEXT, POSITIVE, NEGATIVE, " ", REPORTER,
            ),
            (
                "reporter", PROJECT, "AC-1", TEXT, POSITIVE, NEGATIVE, REASON, "",
            ),
        ];
        for (name, project, id, text, positive, negative, reason, reporter) in cases {
            let error = propose(
                pool, project, id, text, positive, negative, reason, reporter,
            )
            .await
            .unwrap_err();
            invalid(error, name);
        }
    }

    #[tokio::test]
    async fn a_proposal_for_an_existing_criterion_is_refused() {
        let store = store().await;
        let pool = store.pool();
        add_criterion(pool, PROJECT, "AC-LOBBY-001", TEXT, POSITIVE, NEGATIVE)
            .await
            .unwrap();

        let error = propose(
            pool,
            PROJECT,
            "AC-LOBBY-001",
            TEXT,
            POSITIVE,
            NEGATIVE,
            REASON,
            REPORTER,
        )
        .await
        .unwrap_err();
        invalid(error, "AC-LOBBY-001");
        assert!(open_proposals(pool, PROJECT).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_duplicate_open_proposal_is_refused() {
        let store = store().await;
        let pool = store.pool();
        let first = file(pool, "AC-LOBBY-001").await;

        let error = propose(
            pool,
            PROJECT,
            "AC-LOBBY-001",
            TEXT,
            POSITIVE,
            NEGATIVE,
            REASON,
            REPORTER,
        )
        .await
        .unwrap_err();
        invalid(error, &first.id);

        let open = open_proposals(pool, PROJECT).await.unwrap();
        assert_eq!(open.len(), 1);
    }

    #[tokio::test]
    async fn a_rejected_identifier_can_be_proposed_again() {
        let store = store().await;
        let pool = store.pool();
        let first = file(pool, "AC-LOBBY-001").await;
        reject(pool, &first.id, "owner").await.unwrap();

        let second = file(pool, "AC-LOBBY-001").await;
        assert_eq!(second.state, State::Open);
        assert_ne!(second.id, first.id);
    }

    #[tokio::test]
    async fn accept_refuses_a_proposal_that_is_not_open() {
        let store = store().await;
        let pool = store.pool();
        let proposal = file(pool, "AC-LOBBY-001").await;
        reject(pool, &proposal.id, "owner").await.unwrap();

        let error = accept(pool, &proposal.id, "owner").await.unwrap_err();
        invalid(error, "rejected");
    }

    #[tokio::test]
    async fn accept_writes_the_criterion_and_a_second_accept_is_refused() {
        let store = store().await;
        let pool = store.pool();
        let proposal = file(pool, "AC-LOBBY-001").await;

        let decided = accept(pool, &proposal.id, "owner").await.unwrap();
        assert_eq!(decided.state, State::Accepted);
        assert_eq!(decided.decided_by.as_deref(), Some("owner"));
        assert!(decided.decided_at.is_some());

        let criteria = list_criteria(pool, PROJECT).await.unwrap();
        assert_eq!(criteria.len(), 1);
        assert_eq!(criteria[0].id, "AC-LOBBY-001");
        assert_eq!(criteria[0].text, TEXT);
        assert_eq!(criteria[0].positive_case, POSITIVE);
        assert_eq!(criteria[0].negative_case, NEGATIVE);

        let error = accept(pool, &proposal.id, "owner").await.unwrap_err();
        invalid(error, "accepted");
    }

    #[tokio::test]
    async fn reject_writes_no_criterion_and_a_second_reject_is_refused() {
        let store = store().await;
        let pool = store.pool();
        let proposal = file(pool, "AC-LOBBY-001").await;

        let decided = reject(pool, &proposal.id, "owner").await.unwrap();
        assert_eq!(decided.state, State::Rejected);
        assert!(list_criteria(pool, PROJECT).await.unwrap().is_empty());

        let error = reject(pool, &proposal.id, "owner").await.unwrap_err();
        invalid(error, "rejected");
        assert!(list_criteria(pool, PROJECT).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_accepted_criterion_changes_the_criteria_hash() {
        let store = store().await;
        let pool = store.pool();
        add_criterion(pool, PROJECT, "AC-LOBBY-001", TEXT, POSITIVE, NEGATIVE)
            .await
            .unwrap();
        let before = criteria_hash(pool, PROJECT).await.unwrap();

        let proposal = file(pool, "AC-LOBBY-002").await;
        accept(pool, &proposal.id, "owner").await.unwrap();

        let after = criteria_hash(pool, PROJECT).await.unwrap();
        assert_ne!(before, after);
    }

    #[tokio::test]
    async fn a_proposal_row_cannot_be_deleted() {
        let store = store().await;
        let pool = store.pool();
        let proposal = file(pool, "AC-LOBBY-001").await;

        let error = sqlx::query("DELETE FROM ac_gap_proposal WHERE id = $1")
            .bind(&proposal.id)
            .execute(pool)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("keep their history"));

        let stored = get(pool, &proposal.id).await.unwrap().unwrap();
        assert_eq!(stored.state, State::Open);
    }

    #[tokio::test]
    async fn an_unknown_stored_state_is_an_integrity_error() {
        let error = State::from_stored("pending").unwrap_err();
        assert!(matches!(error, AerieError::Integrity(_)));
        for state in State::ALL {
            assert_eq!(State::from_stored(state.as_str()).unwrap(), state);
        }
    }

    #[tokio::test]
    async fn the_audit_row_holds_no_text_and_no_reason() {
        let store = store().await;
        let pool = store.pool();
        let proposal = file(pool, "AC-LOBBY-001").await;

        let detail: String =
            sqlx::query_scalar("SELECT detail_json FROM audit_events WHERE action = $1")
                .bind("criteria.gap_proposed")
                .fetch_one(pool)
                .await
                .unwrap();
        assert!(detail.contains(&proposal.id));
        assert!(detail.contains("AC-LOBBY-001"));
        assert!(!detail.contains(TEXT));
        assert!(!detail.contains(REASON));
    }

    #[tokio::test]
    async fn a_missing_proposal_is_not_found() {
        let store = store().await;
        let pool = store.pool();
        assert!(get(pool, "missing").await.unwrap().is_none());
        let error = accept(pool, "missing", "owner").await.unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)));
    }
}
