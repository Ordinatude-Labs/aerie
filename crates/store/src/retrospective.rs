//! The learning loop: retrospectives and guardrail candidates.
//!
//! A retrospective is a structured record. Every field is a short value from a
//! closed set, an identifier, or a count. No field holds free-form model text.
//!
//! A finding is classified by [`Class`], and the class sets the threshold. The
//! count is by `mechanism`, meaning the cause and not the file. Two findings
//! with the same mechanism from two projects are the same candidate, so a
//! repeated cause raises one candidate and not one per file.
//!
//! A [`Candidate`] is a proposal. The owner promotes it. Nothing in this module
//! installs a guardrail, and a guardrail never approves.
//!
//! Every retrospective opens with [`BUDGET_TOKENS`], and each finding records
//! its cost. A spend that would pass the budget is refused, so a runaway
//! cannot be invisible.
//!
//! The caller produces the record. This module stores and counts it, and it
//! makes no network call and no model call.
//!
//! Every open and every raised candidate writes one audit row with identifiers
//! and counts. The audit row never holds a finding note.

use aerie_core::{AerieError, Result, now_unix};
use serde_json::json;
use sqlx::{AnyPool, Row};

use crate::audit::append_audit;

/// The fixed token budget of one retrospective.
pub const BUDGET_TOKENS: i64 = 2048;

/// The class of one finding.
///
/// The class sets the number of occurrences of one mechanism that raise a
/// guardrail candidate. The four severe classes raise on the first occurrence,
/// [`Class::High`] raises on the second, and every other class raises on the
/// third.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Class {
    /// A security defect.
    Security,
    /// A defect that can corrupt or lose stored data.
    DataIntegrity,
    /// A defect that can destroy work or a machine.
    DestructiveAction,
    /// A claim or a citation that the evidence does not support.
    FabricatedEvidence,
    /// A defect with high severity that is not in a severe class above.
    High,
    /// Any other defect.
    Other,
}

impl Class {
    /// Every class that the schema accepts.
    pub const ALL: [Self; 6] = [
        Self::Security,
        Self::DataIntegrity,
        Self::DestructiveAction,
        Self::FabricatedEvidence,
        Self::High,
        Self::Other,
    ];

    /// Returns the stored name of the class.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Security => "security",
            Self::DataIntegrity => "data_integrity",
            Self::DestructiveAction => "destructive_action",
            Self::FabricatedEvidence => "fabricated_evidence",
            Self::High => "high",
            Self::Other => "other",
        }
    }

    /// Returns the class for a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] for a name that the schema does not
    /// allow, which means that the row was edited by hand.
    pub fn from_stored(stored: &str) -> Result<Self> {
        match stored {
            "security" => Ok(Self::Security),
            "data_integrity" => Ok(Self::DataIntegrity),
            "destructive_action" => Ok(Self::DestructiveAction),
            "fabricated_evidence" => Ok(Self::FabricatedEvidence),
            "high" => Ok(Self::High),
            "other" => Ok(Self::Other),
            other => Err(AerieError::Integrity(format!(
                "the finding class {other} is not one that the schema allows"
            ))),
        }
    }

    /// Returns the number of occurrences of one mechanism that raise a
    /// candidate.
    ///
    /// The value is 1 for the four severe classes, 2 for [`Class::High`], and
    /// 3 for [`Class::Other`].
    #[must_use]
    pub const fn threshold(self) -> i64 {
        match self {
            Self::Security
            | Self::DataIntegrity
            | Self::DestructiveAction
            | Self::FabricatedEvidence => 1,
            Self::High => 2,
            Self::Other => 3,
        }
    }
}

/// Why a retrospective started.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Trigger {
    /// A case in the unknown-failure lane reached `promoted`.
    UnclassifiedResolved,
    /// A task finished.
    TaskFinished,
}

impl Trigger {
    /// Returns the stored name of the trigger.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnclassifiedResolved => "unclassified_resolved",
            Self::TaskFinished => "task_finished",
        }
    }

    /// Returns the trigger for a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] for a name that the schema does not
    /// allow, which means that the row was edited by hand.
    pub fn from_stored(stored: &str) -> Result<Self> {
        match stored {
            "unclassified_resolved" => Ok(Self::UnclassifiedResolved),
            "task_finished" => Ok(Self::TaskFinished),
            other => Err(AerieError::Integrity(format!(
                "the retrospective trigger {other} is not one that the schema allows"
            ))),
        }
    }
}

/// One retrospective.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    /// The retrospective identifier.
    pub id: String,
    /// The project that owns the retrospective.
    pub project: String,
    /// What the retrospective covers: a task identifier or a short subject.
    pub subject: String,
    /// Why the retrospective started.
    pub trigger: Trigger,
    /// The unclassified case, when the trigger names one.
    pub case_id: Option<String>,
    /// The token budget, fixed when the retrospective opened.
    pub budget_tokens: i64,
    /// The tokens that the findings have spent.
    pub spent_tokens: i64,
    /// When the retrospective opened, in Unix seconds.
    pub created_at: i64,
}

/// One finding in a retrospective.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Finding {
    /// The finding identifier.
    pub id: String,
    /// The retrospective that holds the finding.
    pub retrospective_id: String,
    /// The cause, not the file. Findings with the same mechanism share a
    /// candidate.
    pub mechanism: String,
    /// The class of the finding, which sets the threshold.
    pub class: Class,
    /// A short note for the reviewer. It is never copied into an audit row.
    pub note: String,
    /// When the finding was recorded, in Unix seconds.
    pub created_at: i64,
}

/// One guardrail candidate.
///
/// A candidate is a proposal for the owner. It can block, warn, or request an
/// approval once the owner promotes it. It never approves.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Candidate {
    /// The mechanism that the candidates share.
    pub mechanism: String,
    /// The class in force, which is the class of the finding with the lowest
    /// threshold.
    pub class: Class,
    /// The number of findings with this mechanism, over every project.
    pub occurrences: i64,
    /// The threshold that raised the candidate.
    pub threshold: i64,
    /// When the candidate was last raised or updated, in Unix seconds.
    pub raised_at: i64,
    /// The retrospective that raised or last updated the candidate.
    pub retrospective_id: String,
}

/// The columns that [`Record`] needs, in the order of [`record_from_row`].
const RECORD_COLUMNS: &str =
    "id, project, subject, trigger, case_id, budget_tokens, spent_tokens, created_at";

/// The columns that [`Finding`] needs, in the order of [`finding_from_row`].
const FINDING_COLUMNS: &str = "id, retrospective_id, mechanism, class, note, created_at";

/// The columns that [`Candidate`] needs, in the order of [`candidate_from_row`].
const CANDIDATE_COLUMNS: &str =
    "mechanism, class, occurrences, threshold, raised_at, retrospective_id";

/// Refuses a value that is empty after trimming.
fn require(value: &str, name: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(AerieError::Invalid(format!(
            "a retrospective needs a {name}"
        )));
    }
    Ok(())
}

fn record_from_row(row: &sqlx::any::AnyRow) -> Result<Record> {
    Ok(Record {
        id: row.try_get("id")?,
        project: row.try_get("project")?,
        subject: row.try_get("subject")?,
        trigger: Trigger::from_stored(&row.try_get::<String, _>("trigger")?)?,
        case_id: row.try_get("case_id")?,
        budget_tokens: row.try_get("budget_tokens")?,
        spent_tokens: row.try_get("spent_tokens")?,
        created_at: row.try_get("created_at")?,
    })
}

fn finding_from_row(row: &sqlx::any::AnyRow) -> Result<Finding> {
    Ok(Finding {
        id: row.try_get("id")?,
        retrospective_id: row.try_get("retrospective_id")?,
        mechanism: row.try_get("mechanism")?,
        class: Class::from_stored(&row.try_get::<String, _>("class")?)?,
        note: row.try_get("note")?,
        created_at: row.try_get("created_at")?,
    })
}

fn candidate_from_row(row: &sqlx::any::AnyRow) -> Result<Candidate> {
    Ok(Candidate {
        mechanism: row.try_get("mechanism")?,
        class: Class::from_stored(&row.try_get::<String, _>("class")?)?,
        occurrences: row.try_get("occurrences")?,
        threshold: row.try_get("threshold")?,
        raised_at: row.try_get("raised_at")?,
        retrospective_id: row.try_get("retrospective_id")?,
    })
}

/// Opens one retrospective and returns its identifier.
///
/// The retrospective records [`BUDGET_TOKENS`] as its budget and zero as its
/// spend. One audit row names the identifiers and the trigger.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a field is empty, and
/// [`AerieError::Storage`] when a write fails.
pub async fn open(
    pool: &AnyPool,
    project: &str,
    subject: &str,
    trigger: Trigger,
    case_id: Option<&str>,
) -> Result<String> {
    require(project, "project")?;
    require(subject, "subject")?;
    if let Some(case_id) = case_id {
        require(case_id, "case identifier")?;
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO retrospective \
             (id, project, subject, trigger, case_id, budget_tokens, spent_tokens, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 0, $7)",
    )
    .bind(&id)
    .bind(project.trim())
    .bind(subject.trim())
    .bind(trigger.as_str())
    .bind(case_id.map(str::trim))
    .bind(BUDGET_TOKENS)
    .bind(now_unix())
    .execute(pool)
    .await?;
    append_audit(
        pool,
        None,
        None,
        "retrospective.opened",
        &json!({
            "retrospective_id": &id,
            "project": project.trim(),
            "subject": subject.trim(),
            "trigger": trigger.as_str(),
            "case_id": case_id.map(str::trim),
        }),
    )
    .await?;
    Ok(id)
}

/// Records one finding and returns a candidate when the finding raises or
/// updates one.
///
/// `spent_tokens` is the cost of this finding. The function adds it to the
/// spend of the retrospective and refuses the finding when the sum would pass
/// the budget.
///
/// The count is over every finding with the same mechanism, in every
/// retrospective and every project. The threshold in force is the lowest
/// threshold of the classes that the mechanism holds.
///
/// The return value is `Some` only when this call raised or updated the
/// candidate, so a caller prints it once.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when an identifier, a mechanism, or a note
/// is empty or the spend is negative, [`AerieError::Config`] when the spend
/// would pass the budget, [`AerieError::NotFound`] when the retrospective does
/// not exist, and [`AerieError::Storage`] when a write fails.
pub async fn record_finding(
    pool: &AnyPool,
    retrospective_id: &str,
    mechanism: &str,
    class: Class,
    note: &str,
    spent_tokens: i64,
) -> Result<Option<Candidate>> {
    require(retrospective_id, "retrospective identifier")?;
    require(mechanism, "mechanism")?;
    require(note, "note")?;
    if spent_tokens < 0 {
        return Err(AerieError::Invalid(format!(
            "a finding cannot have a negative spend, and this one spends {spent_tokens}"
        )));
    }
    let mechanism = mechanism.trim();
    let note = note.trim();
    let mut tx = pool.begin().await?;
    let (budget, spent): (i64, i64) =
        sqlx::query_as("SELECT budget_tokens, spent_tokens FROM retrospective WHERE id = $1")
            .bind(retrospective_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| AerieError::NotFound(format!("retrospective {retrospective_id}")))?;
    let total = spent.saturating_add(spent_tokens);
    if total > budget {
        tx.rollback().await?;
        return Err(AerieError::Config(format!(
            "retrospective {retrospective_id} has spent {spent} of {budget} tokens, and a \
             spend of {spent_tokens} would reach {total}"
        )));
    }
    let now = now_unix();
    sqlx::query(
        "INSERT INTO finding (id, retrospective_id, mechanism, class, note, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(retrospective_id)
    .bind(mechanism)
    .bind(class.as_str())
    .bind(note)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE retrospective SET spent_tokens = $1 WHERE id = $2")
        .bind(total)
        .bind(retrospective_id)
        .execute(&mut *tx)
        .await?;

    let stored: Vec<String> = sqlx::query_scalar(
        "SELECT class FROM finding WHERE mechanism = $1 ORDER BY created_at ASC, rowid ASC",
    )
    .bind(mechanism)
    .fetch_all(&mut *tx)
    .await?;
    let occurrences = i64::try_from(stored.len()).unwrap_or(i64::MAX);
    let mut threshold = i64::MAX;
    let mut in_force = class;
    for name in &stored {
        let stored_class = Class::from_stored(name)?;
        if stored_class.threshold() < threshold {
            threshold = stored_class.threshold();
            in_force = stored_class;
        }
    }

    let candidate = if occurrences >= threshold {
        sqlx::query(
            "INSERT INTO guardrail_candidate \
                 (mechanism, class, occurrences, threshold, raised_at, retrospective_id) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (mechanism) DO UPDATE SET \
                 class = excluded.class, \
                 occurrences = excluded.occurrences, \
                 threshold = excluded.threshold, \
                 raised_at = excluded.raised_at, \
                 retrospective_id = excluded.retrospective_id",
        )
        .bind(mechanism)
        .bind(in_force.as_str())
        .bind(occurrences)
        .bind(threshold)
        .bind(now)
        .bind(retrospective_id)
        .execute(&mut *tx)
        .await?;
        Some(Candidate {
            mechanism: mechanism.to_owned(),
            class: in_force,
            occurrences,
            threshold,
            raised_at: now,
            retrospective_id: retrospective_id.to_owned(),
        })
    } else {
        None
    };
    tx.commit().await?;

    if let Some(raised) = &candidate {
        append_audit(
            pool,
            None,
            None,
            "guardrail.candidate_raised",
            &json!({
                "retrospective_id": retrospective_id,
                "mechanism": raised.mechanism,
                "occurrences": raised.occurrences,
                "threshold": raised.threshold,
                "class": raised.class.as_str(),
            }),
        )
        .await?;
    }
    Ok(candidate)
}

/// Returns every guardrail candidate, in mechanism order.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when a stored class is not one that the
/// schema allows, and [`AerieError::Storage`] when the query fails.
pub async fn candidates(pool: &AnyPool) -> Result<Vec<Candidate>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {CANDIDATE_COLUMNS} FROM guardrail_candidate ORDER BY mechanism ASC"
    )))
    .fetch_all(pool)
    .await?;
    rows.iter().map(candidate_from_row).collect()
}

/// Returns one retrospective and its findings, when it exists.
///
/// The findings are ordered oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the identifier is empty,
/// [`AerieError::Integrity`] when a stored trigger or class is not one that the
/// schema allows, and [`AerieError::Storage`] when the query fails.
pub async fn retrospective(pool: &AnyPool, id: &str) -> Result<Option<(Record, Vec<Finding>)>> {
    require(id, "retrospective identifier")?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {RECORD_COLUMNS} FROM retrospective WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let record = record_from_row(&row)?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {FINDING_COLUMNS} FROM finding WHERE retrospective_id = $1 \
         ORDER BY created_at ASC, rowid ASC"
    )))
    .bind(id)
    .fetch_all(pool)
    .await?;
    let findings = rows.iter().map(finding_from_row).collect::<Result<_>>()?;
    Ok(Some((record, findings)))
}

/// Opens a retrospective for a promoted unclassified case.
///
/// The trigger is [`Trigger::UnclassifiedResolved`] and the case identifier is
/// recorded. A case that is not `promoted` is refused, so the learning loop
/// starts from a resolved case and not from an open one.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the case does not exist,
/// [`AerieError::Invalid`] when the case is not `promoted`, and
/// [`AerieError::Storage`] when a write fails.
pub async fn open_retrospective_for_case(pool: &AnyPool, case_id: &str) -> Result<String> {
    let case = crate::unclassified::get(pool, case_id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("unclassified case {case_id}")))?;
    if case.stage != crate::unclassified::Stage::Promoted {
        return Err(AerieError::Invalid(format!(
            "unclassified case {case_id} is {}; a retrospective needs promoted",
            case.stage.as_str()
        )));
    }
    open(
        pool,
        &case.project,
        &case.subject,
        Trigger::UnclassifiedResolved,
        Some(&case.id),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;
    use crate::unclassified::{self, Reason};

    async fn store() -> Store {
        Store::open_memory().await.unwrap()
    }

    async fn opened(pool: &AnyPool) -> String {
        open(pool, "lobby", "task-1", Trigger::TaskFinished, None)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn the_threshold_holds_for_every_class() {
        let store = store().await;
        let pool = store.pool();
        let id = opened(pool).await;

        for class in Class::ALL {
            let mechanism = format!("mechanism-{}", class.as_str());
            for _ in 1..class.threshold() {
                let raised = record_finding(pool, &id, &mechanism, class, "a short note", 1)
                    .await
                    .unwrap();
                assert!(
                    raised.is_none(),
                    "{} raised below its threshold",
                    class.as_str()
                );
            }
            let raised = record_finding(pool, &id, &mechanism, class, "a short note", 1)
                .await
                .unwrap()
                .expect("the threshold must raise a candidate");
            assert_eq!(raised.occurrences, class.threshold());
            assert_eq!(raised.threshold, class.threshold());
            assert_eq!(raised.mechanism, mechanism);

            let raised = record_finding(pool, &id, &mechanism, class, "a short note", 1)
                .await
                .unwrap()
                .expect("a further finding must update the candidate");
            assert_eq!(raised.occurrences, class.threshold() + 1);
        }

        assert_eq!(candidates(pool).await.unwrap().len(), Class::ALL.len());
    }

    #[tokio::test]
    async fn a_security_finding_raises_on_its_first_occurrence() {
        let store = store().await;
        let pool = store.pool();
        let id = opened(pool).await;

        let raised = record_finding(pool, &id, "unchecked path", Class::Security, "a note", 1)
            .await
            .unwrap()
            .expect("a security finding raises at once");
        assert_eq!(raised.occurrences, 1);
        assert_eq!(raised.threshold, 1);
        assert_eq!(raised.class, Class::Security);
    }

    #[tokio::test]
    async fn one_mechanism_over_two_projects_raises_one_candidate() {
        let store = store().await;
        let pool = store.pool();
        let first = open(pool, "lobby", "task-1", Trigger::TaskFinished, None)
            .await
            .unwrap();
        let second = open(pool, "lab", "task-2", Trigger::TaskFinished, None)
            .await
            .unwrap();

        let raised = record_finding(pool, &first, "stale lock", Class::High, "a note", 1)
            .await
            .unwrap();
        assert!(raised.is_none());

        let raised = record_finding(pool, &second, "stale lock", Class::High, "a note", 1)
            .await
            .unwrap()
            .expect("the second occurrence raises");
        assert_eq!(raised.occurrences, 2);
        assert_eq!(raised.retrospective_id, second);

        let rows = candidates(pool).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].mechanism, "stale lock");
        assert_eq!(rows[0].occurrences, 2);
    }

    #[tokio::test]
    async fn a_lower_threshold_takes_force_for_a_shared_mechanism() {
        let store = store().await;
        let pool = store.pool();
        let id = opened(pool).await;

        let raised = record_finding(pool, &id, "stale lock", Class::Other, "a note", 1)
            .await
            .unwrap();
        assert!(raised.is_none());

        let raised = record_finding(pool, &id, "stale lock", Class::Security, "a note", 1)
            .await
            .unwrap()
            .expect("the security class lowers the threshold");
        assert_eq!(raised.threshold, 1);
        assert_eq!(raised.class, Class::Security);
        assert_eq!(raised.occurrences, 2);
    }

    #[tokio::test]
    async fn the_spend_is_recorded_and_the_budget_is_enforced() {
        let store = store().await;
        let pool = store.pool();
        let id = opened(pool).await;
        record_finding(pool, &id, "a cause", Class::Other, "a note", 10)
            .await
            .unwrap();
        let (record, _) = retrospective(pool, &id).await.unwrap().unwrap();
        assert_eq!(record.budget_tokens, BUDGET_TOKENS);
        assert_eq!(record.spent_tokens, 10);

        let error = record_finding(
            pool,
            &id,
            "another cause",
            Class::Other,
            "a note",
            BUDGET_TOKENS,
        )
        .await
        .unwrap_err();
        match error {
            AerieError::Config(message) => {
                assert!(message.contains("10"));
                assert!(message.contains(&BUDGET_TOKENS.to_string()));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_empty_field_is_refused() {
        let store = store().await;
        let pool = store.pool();
        let id = opened(pool).await;

        assert!(matches!(
            record_finding(pool, &id, " ", Class::Other, "a note", 1).await,
            Err(AerieError::Invalid(_))
        ));
        assert!(matches!(
            record_finding(pool, &id, "a cause", Class::Other, " ", 1).await,
            Err(AerieError::Invalid(_))
        ));
        assert!(matches!(
            record_finding(pool, "", "a cause", Class::Other, "a note", 1).await,
            Err(AerieError::Invalid(_))
        ));
        assert!(matches!(
            record_finding(pool, &id, "a cause", Class::Other, "a note", -1).await,
            Err(AerieError::Invalid(_))
        ));
        assert!(matches!(
            open(pool, "", "task-1", Trigger::TaskFinished, None).await,
            Err(AerieError::Invalid(_))
        ));
        assert!(matches!(
            retrospective(pool, "").await,
            Err(AerieError::Invalid(_))
        ));
    }

    #[tokio::test]
    async fn an_unknown_retrospective_is_refused() {
        let store = store().await;
        let error = record_finding(
            store.pool(),
            "missing",
            "a cause",
            Class::Other,
            "a note",
            0,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)));
        assert!(
            retrospective(store.pool(), "missing")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn the_audit_row_never_holds_the_note() {
        let store = store().await;
        let pool = store.pool();
        let id = opened(pool).await;
        record_finding(pool, &id, "stale lock", Class::Security, "a secret note", 1)
            .await
            .unwrap();

        let stored: Vec<String> = sqlx::query_scalar(
            "SELECT action || ' ' || detail_json FROM audit_events ORDER BY id ASC",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        assert!(!stored.iter().any(|row| row.contains("a secret note")));
        assert!(
            stored
                .iter()
                .any(|row| row.contains("guardrail.candidate_raised"))
        );
        assert!(
            stored
                .iter()
                .any(|row| row.contains("retrospective.opened"))
        );
    }

    #[tokio::test]
    async fn a_promoted_case_opens_a_retrospective() {
        let store = store().await;
        let pool = store.pool();
        let case = unclassified::enter(
            pool,
            "lobby",
            "task-1",
            None,
            Reason::UnmodeledEvent,
            "an event arrived",
        )
        .await
        .unwrap();
        assert!(matches!(
            open_retrospective_for_case(pool, &case.id).await,
            Err(AerieError::Invalid(_))
        ));

        unclassified::snapshot(pool, &case.id, "a1b2")
            .await
            .unwrap();
        unclassified::triage(pool, &case.id, "a race", "add a lock", "small")
            .await
            .unwrap();
        unclassified::promote(pool, &case.id, "F-001", "postmortem", "retry", "a check")
            .await
            .unwrap();

        let id = open_retrospective_for_case(pool, &case.id).await.unwrap();
        let (record, findings) = retrospective(pool, &id).await.unwrap().unwrap();
        assert_eq!(record.trigger, Trigger::UnclassifiedResolved);
        assert_eq!(record.case_id.as_deref(), Some(case.id.as_str()));
        assert_eq!(record.project, "lobby");
        assert_eq!(record.subject, "task-1");
        assert!(findings.is_empty());

        assert!(matches!(
            open_retrospective_for_case(pool, "missing").await,
            Err(AerieError::NotFound(_))
        ));
    }

    #[test]
    fn stored_names_round_trip() {
        for class in Class::ALL {
            assert_eq!(Class::from_stored(class.as_str()).unwrap(), class);
        }
        for trigger in [Trigger::UnclassifiedResolved, Trigger::TaskFinished] {
            assert_eq!(Trigger::from_stored(trigger.as_str()).unwrap(), trigger);
        }
        assert!(Class::from_stored("unknown").is_err());
        assert!(Trigger::from_stored("unknown").is_err());
    }
}
