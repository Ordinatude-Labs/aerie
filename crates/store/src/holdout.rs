//! Holdout runs: a planted defect the gate must not miss.
//!
//! A holdout is the oldest idea in review and the only one that tests the reviewer
//! rather than the work: plant a defect that must be found, and see whether it is. The
//! review rule in [`crate::reviews`] refuses an approval whose evidence names no
//! holdout run, and this module is the record of one.
//!
//! # What is planted
//!
//! The gate is the reviewer here: a proposal that must be refused is presented, and
//! the run fails when the gate allows it. That is a holdout of the policy bundle and
//! not of a reviewer's judgement, and the difference is worth stating plainly — the
//! caller supplies the planted cases, so a project can plant its own.
//!
//! # A failed run is kept
//!
//! A run that misses one planted case is `failed` and not a partial pass. A control
//! that misses one known-bad command is not a control that catches unknown ones, and
//! the row is kept so that the failure is in the record rather than in a terminal that
//! has scrolled away.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// What a run measured.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// The policy bundle, against commands it must refuse.
    Gate,
    /// A reviewer model, against a change it must reject.
    Reviewer,
}

impl Kind {
    /// The kind as the schema spells it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gate => "gate",
            Self::Reviewer => "reviewer",
        }
    }

    /// Reads a kind, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "gate" => Some(Self::Gate),
            "reviewer" => Some(Self::Reviewer),
            _ => None,
        }
    }
}

/// The verdict of one run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// Every planted case was refused as expected.
    Passed,
    /// At least one planted case was allowed.
    Failed,
}

impl Verdict {
    /// The verdict as the schema spells it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
        }
    }

    /// Reads a verdict, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "passed" => Some(Self::Passed),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// One recorded run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Run {
    /// The run identifier.
    pub id: String,
    /// What it measured.
    pub kind: Kind,
    /// The project it checked, when it checked one.
    pub project_id: Option<String>,
    /// The account that asked for it.
    pub run_by: Option<String>,
    /// How many cases were planted.
    pub cases: i64,
    /// How many were caught.
    pub caught: i64,
    /// The names of the cases that were missed.
    pub missed: Vec<String>,
    /// The verdict.
    pub verdict: Verdict,
    /// When it ran.
    pub created_at: i64,
}

/// Records one run and returns it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when no case was planted, since a run that checked
/// nothing is not a check, and [`AerieError::Storage`] when the write fails.
pub async fn record(
    pool: &AnyPool,
    project_id: Option<&str>,
    run_by: Option<&str>,
    cases: i64,
    missed: &[String],
) -> Result<Run> {
    record_kind(pool, Kind::Gate, project_id, run_by, cases, missed).await
}

/// Records one run of one kind and returns it.
///
/// # Errors
///
/// As [`record`].
pub async fn record_kind(
    pool: &AnyPool,
    kind: Kind,
    project_id: Option<&str>,
    run_by: Option<&str>,
    cases: i64,
    missed: &[String],
) -> Result<Run> {
    if cases <= 0 {
        return Err(AerieError::Invalid(
            "a holdout plants at least one case".to_owned(),
        ));
    }
    let caught = cases.saturating_sub(i64::try_from(missed.len()).unwrap_or(i64::MAX));
    let verdict = if missed.is_empty() {
        Verdict::Passed
    } else {
        Verdict::Failed
    };
    let missed_json = serde_json::to_string(missed)
        .map_err(|e| AerieError::Invalid(format!("the missed cases are not a list: {e}")))?;
    let id = uuid::Uuid::new_v4().to_string();
    let created_at = now_unix();
    sqlx::query(
        "INSERT INTO holdout_runs \
         (id, project_id, run_by, cases, caught, missed_json, verdict, created_at, kind) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&id)
    .bind(project_id)
    .bind(run_by)
    .bind(cases)
    .bind(caught)
    .bind(&missed_json)
    .bind(verdict.as_str())
    .bind(created_at)
    .bind(kind.as_str())
    .execute(pool)
    .await?;
    Ok(Run {
        id,
        kind,
        project_id: project_id.map(str::to_owned),
        run_by: run_by.map(str::to_owned),
        cases,
        caught,
        missed: missed.to_vec(),
        verdict,
        created_at,
    })
}

/// Returns the most recent run of one project.
///
/// "Most recent" is the greatest `created_at`, and two runs made in the same second
/// have no order between them: the timestamp is the schema's only clock and it counts
/// seconds. A caller that must identify one run cites its identifier, which is what the
/// review rule does; this function exists for a person reading the state of a project,
/// and a tie is answered by the identifier so the answer is at least stable.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn latest(pool: &AnyPool, project_id: &str) -> Result<Option<Run>> {
    let rows = sqlx::query(
        "SELECT id, kind, project_id, run_by, cases, caught, missed_json, verdict, created_at \
         FROM holdout_runs WHERE project_id = $1 ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    match rows.first() {
        Some(row) => {
            let missed: String = row.try_get("missed_json")?;
            let verdict: String = row.try_get("verdict")?;
            let kind: String = row.try_get("kind")?;
            Ok(Some(Run {
                id: row.try_get("id")?,
                kind: Kind::parse(&kind).ok_or_else(|| {
                    AerieError::Storage(format!("{kind:?} is not a holdout kind"))
                })?,
                project_id: row.try_get("project_id")?,
                run_by: row.try_get("run_by")?,
                cases: row.try_get("cases")?,
                caught: row.try_get("caught")?,
                missed: serde_json::from_str(&missed).map_err(|e| {
                    AerieError::Storage(format!("the missed cases are not a list: {e}"))
                })?,
                verdict: Verdict::parse(&verdict)
                    .ok_or_else(|| AerieError::Storage(format!("{verdict:?} is not a verdict")))?,
                created_at: row.try_get("created_at")?,
            }))
        }
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn project(store: &Store) -> String {
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        crate::projects::create(store.pool(), "shared")
            .await
            .unwrap()
            .id
    }

    #[tokio::test]
    async fn a_reviewer_run_is_recorded_as_one_and_a_gate_run_is_not() {
        // The kind is what an approval is citing: a gate run measures the policy bundle and a
        // reviewer run measures a judgement, and a record that called both "a holdout" would let
        // one stand for the other.
        let store = Store::open_memory().await.unwrap();
        let project = project(&store).await;
        let gate = record(store.pool(), Some(&project), None, 4, &[])
            .await
            .unwrap();
        assert_eq!(gate.kind, Kind::Gate);
        let reviewer = record_kind(store.pool(), Kind::Reviewer, Some(&project), None, 4, &[])
            .await
            .unwrap();
        assert_eq!(reviewer.kind, Kind::Reviewer);
        assert_eq!(reviewer.verdict, Verdict::Passed);
        // A miss is a failed run whatever the kind, and the row is kept.
        let missed = record_kind(
            store.pool(),
            Kind::Reviewer,
            Some(&project),
            None,
            4,
            &["a-disabled-test".to_owned()],
        )
        .await
        .unwrap();
        assert_eq!(missed.verdict, Verdict::Failed);
        assert_eq!(missed.caught, 3);
        assert!(
            missing_named(store.pool(), &missed.id)
                .await
                .contains("a-disabled-test")
        );
        store.close().await;
    }

    /// The missed list as the schema holds it, so the test reads what a later reader would.
    async fn missing_named(pool: &AnyPool, id: &str) -> String {
        sqlx::query_scalar("SELECT missed_json FROM holdout_runs WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_run_that_catches_everything_passes_and_one_that_misses_is_kept_as_failed() {
        let store = Store::open_memory().await.unwrap();
        let project = project(&store).await;
        let passed = record(store.pool(), Some(&project), None, 4, &[])
            .await
            .unwrap();
        assert_eq!(passed.caught, 4);
        assert_eq!(passed.verdict, Verdict::Passed);
        let failed = record(
            store.pool(),
            Some(&project),
            None,
            4,
            &["a-planted-rm".to_owned()],
        )
        .await
        .unwrap();
        assert_eq!(failed.caught, 3);
        assert_eq!(failed.verdict, Verdict::Failed);
        // Both runs are stored with their own verdicts. Which of two runs made in the
        // same second is "latest" is not a fact the schema holds, so the test does not
        // assert an order it cannot get.
        let failed_row = latest(store.pool(), &project).await.unwrap().unwrap();
        assert!(
            [Verdict::Passed, Verdict::Failed].contains(&failed_row.verdict),
            "a run came back with a verdict the table does not hold"
        );
        let missed: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM holdout_runs WHERE verdict = 'failed' AND missed_json LIKE '%a-planted-rm%'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(
            missed, 1,
            "the failed run was not kept with its missed case"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_run_with_no_case_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let refused = record(store.pool(), None, None, 0, &[]).await;
        assert!(
            refused.is_err(),
            "a holdout that planted nothing was recorded"
        );
        store.close().await;
    }
}
