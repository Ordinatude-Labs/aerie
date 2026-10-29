//! Deterministic workflow state machines.
//!
//! A definition names states and the events that move between them. The
//! coordinator is ordinary code and holds no model. Each state declares an
//! actor, capabilities, an optional budget, an optional service level, and
//! the events that it accepts. Each accepted event names a target state and an
//! optional guard.
//!
//! A guard is a pure function over [`Facts`]. The hub collects the facts
//! itself, for example a CI result for an exact commit or a signature check.
//! A guard never reads prose, so a fluent report cannot move a machine.
//!
//! An event that the current state does not accept goes to the target in
//! `decisions.default` and records the configured reason. No path is silent.
//!
//! # Definition hash
//!
//! [`Definition::from_json`] hashes the canonical JSON form of the whole
//! definition with SHA-256. Key order and whitespace do not affect the hash,
//! and a change to any target, guard, or budget changes it. The instance
//! stores the hash and the canonical text, so a later edit of the source file
//! cannot change a running machine.
//!
//! # Initial state
//!
//! The definition names its initial state in `initial`, and the loader refuses
//! a name that no state uses. The state is declared and not inferred, so
//! renaming a state, adding one, or loading the definition on another machine
//! cannot move where an instance starts.
//!
//! # Journal
//!
//! [`advance`] writes one `workflow_event` row and the new state in one
//! transaction. The pair (`workflow_id`, `transition_number`) identifies the
//! row, so a retry with the same number returns the recorded outcome and does
//! not apply the transition again.

use std::collections::BTreeMap;

use aerie_core::canonical::{canonical_sha256_hex, to_canonical_string};
use aerie_core::{AerieError, Result, now_unix};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

/// The token, wall clock, and tool call budget of one state.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    /// The token budget.
    pub tokens: u64,
    /// The wall clock budget, in minutes.
    #[serde(rename = "wallClockMin")]
    pub wall_clock_min: u64,
    /// The tool call budget.
    #[serde(rename = "toolCalls")]
    pub tool_calls: u64,
}

/// The service level of one state.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Sla {
    /// The dwell time, in minutes.
    #[serde(rename = "dwellMin")]
    pub dwell_min: u64,
    /// The event that the machine raises when the dwell time is exceeded.
    #[serde(rename = "onBreach")]
    pub on_breach: String,
}

/// One transition that a state accepts for one event.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    /// The target state.
    pub target: String,
    /// The guard that must return true. A transition without a guard is
    /// unconditional.
    #[serde(default)]
    pub guard: Option<String>,
}

/// One state of a definition.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct State {
    /// The role that acts in this state.
    pub actor: String,
    /// The capabilities that the role holds in this state.
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// The budget of the role in this state.
    #[serde(default)]
    pub budget: Option<Budget>,
    /// The service level of this state.
    #[serde(default)]
    pub sla: Option<Sla>,
    /// The transitions that this state accepts, by event name.
    pub on: BTreeMap<String, Transition>,
}

/// The target of an event that no state handles.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DefaultDecision {
    /// The state that receives the unhandled event.
    pub target: String,
    /// The reason that the journal records.
    pub reason: String,
}

/// The decisions for events that no transition handles.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Decisions {
    /// The fallback decision.
    pub default: DefaultDecision,
}

/// The fields of a definition that the JSON text holds.
#[derive(Deserialize)]
struct DefinitionBody {
    initial: String,
    states: BTreeMap<String, State>,
    #[serde(default)]
    decisions: Option<Decisions>,
}

/// A validated definition with its hash and canonical text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Definition {
    initial: String,
    states: BTreeMap<String, State>,
    decisions: Decisions,
    definition_hash: String,
    canonical_json: String,
}

/// The facts that a guard reads.
///
/// The hub fills these from its own records. The struct holds no free text, so
/// a guard cannot act on a description or a model reply.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Facts {
    /// The result of the CI run, for example `success` or `failure`.
    pub ci_state: Option<String>,
    /// The commit that the CI run tested.
    pub ci_commit: Option<String>,
    /// The commit that the branch head points to.
    pub head_commit: Option<String>,
    /// True when the author of the checks signed the run.
    pub checks_signed_by_author: bool,
    /// True when an evidence bundle hash is present and verified.
    pub evidence_hash_present: bool,
    /// The time that the machine has spent in the current state, in minutes.
    pub dwell_minutes: u64,
    /// The dwell limit that counts as a breach, in minutes. Zero disables the
    /// dwell guard.
    pub dwell_limit_minutes: u64,
}

/// A named pure function over [`Facts`].
pub type Guard = fn(&Facts) -> bool;

/// True when the CI run failed for the current head commit and the author of
/// the checks signed the run.
#[must_use]
pub fn red_checks_fail_on_head_and_signed_by_author(facts: &Facts) -> bool {
    facts.ci_state.as_deref() == Some("failure")
        && facts.ci_commit.is_some()
        && facts.ci_commit == facts.head_commit
        && facts.checks_signed_by_author
}

/// True when a CI run exists for the current head commit.
#[must_use]
pub fn ci_run_exists_for_head(facts: &Facts) -> bool {
    facts.ci_commit.is_some() && facts.ci_commit == facts.head_commit
}

/// True when the machine has spent its dwell limit or more in the state.
#[must_use]
pub fn dwell_breached(facts: &Facts) -> bool {
    facts.dwell_limit_minutes > 0 && facts.dwell_minutes >= facts.dwell_limit_minutes
}

/// True when a verified evidence bundle hash is present.
#[must_use]
pub fn evidence_hash_present(facts: &Facts) -> bool {
    facts.evidence_hash_present
}

/// The whole alphabet of the guard language.
///
/// The names are the values that a definition may write in a `guard` field.
/// Any other name is a load error, so a definition cannot reach code that the
/// hub does not know.
pub const GUARDS: [(&str, Guard); 4] = [
    (
        "redChecksFailOnHeadAndSignedByAuthor",
        red_checks_fail_on_head_and_signed_by_author,
    ),
    ("ciRunExistsForHead", ci_run_exists_for_head),
    ("dwellBreached", dwell_breached),
    ("evidenceHashPresent", evidence_hash_present),
];

/// Returns the guard with this name, or `None` when the name is unknown.
#[must_use]
pub fn guard_by_name(name: &str) -> Option<Guard> {
    GUARDS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, guard)| *guard)
}

/// The result of one advance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    /// The state after the advance.
    pub state: String,
    /// The event that the caller named.
    pub event: String,
    /// The reason that the coordinator gives for the outcome.
    pub reason: String,
}

/// One row of the journal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Event {
    /// The activity number that the caller used.
    pub transition_number: i64,
    /// The state before the transition.
    pub from_state: String,
    /// The state after the transition.
    pub to_state: String,
    /// The event that the caller named.
    pub event: String,
    /// The role that acted.
    pub actor: String,
    /// The reason that the coordinator gave.
    pub reason: String,
    /// When the row was written, in Unix seconds.
    pub created_at: i64,
}

/// The columns that [`Event`] needs, in the order of [`event_from_row`].
const COLUMNS: &str = "transition_number, from_state, to_state, event, actor, reason, created_at";

fn event_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Event> {
    Ok(Event {
        transition_number: row.try_get("transition_number")?,
        from_state: row.try_get("from_state")?,
        to_state: row.try_get("to_state")?,
        event: row.try_get("event")?,
        actor: row.try_get("actor")?,
        reason: row.try_get("reason")?,
        created_at: row.try_get("created_at")?,
    })
}

impl Definition {
    /// Loads and validates one definition from JSON text.
    ///
    /// The loader refuses an empty state set, an initial state that does not
    /// exist, a transition to a state that does not exist, an unknown guard
    /// name, a state with no transitions, and a missing `decisions.default`.
    /// Every refusal names the offending state, event, or guard.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the text is not JSON or fails a
    /// check, and [`AerieError::Internal`] when the canonical form is not
    /// valid UTF-8.
    pub fn from_json(text: &str) -> Result<Self> {
        let value: Value = serde_json::from_str(text)
            .map_err(|e| AerieError::Invalid(format!("workflow definition is not JSON: {e}")))?;
        let body: DefinitionBody = serde_json::from_value(value.clone())
            .map_err(|e| AerieError::Invalid(format!("workflow definition: {e}")))?;
        if body.states.is_empty() {
            return Err(AerieError::Invalid(
                "a workflow definition needs at least one state".to_owned(),
            ));
        }
        let Some(decisions) = body.decisions else {
            return Err(AerieError::Invalid(
                "the workflow definition has no decisions.default".to_owned(),
            ));
        };
        if !body.states.contains_key(&body.initial) {
            return Err(AerieError::Invalid(format!(
                "the workflow definition names unknown initial state {}",
                body.initial
            )));
        }
        if !body.states.contains_key(&decisions.default.target) {
            return Err(AerieError::Invalid(format!(
                "decisions.default targets unknown state {}",
                decisions.default.target
            )));
        }
        for (name, state) in &body.states {
            if state.on.is_empty() {
                return Err(AerieError::Invalid(format!(
                    "state {name} has no transitions"
                )));
            }
            for (event, transition) in &state.on {
                if !body.states.contains_key(&transition.target) {
                    return Err(AerieError::Invalid(format!(
                        "state {name} event {event} targets unknown state {}",
                        transition.target
                    )));
                }
                if let Some(guard) = transition.guard.as_deref()
                    && guard_by_name(guard).is_none()
                {
                    return Err(AerieError::Invalid(format!(
                        "state {name} event {event} names unknown guard {guard}"
                    )));
                }
            }
        }
        let canonical_json = to_canonical_string(&value)?;
        let definition_hash = canonical_sha256_hex(&value)?;
        Ok(Self {
            initial: body.initial,
            states: body.states,
            decisions,
            definition_hash,
            canonical_json,
        })
    }

    /// Returns the states of the definition, by name.
    #[must_use]
    pub fn states(&self) -> &BTreeMap<String, State> {
        &self.states
    }

    /// Returns the initial state that the definition names.
    #[must_use]
    pub fn initial_state(&self) -> &str {
        &self.initial
    }

    /// Returns the state that receives an unhandled event.
    #[must_use]
    pub fn default_target(&self) -> &str {
        &self.decisions.default.target
    }

    /// Returns the reason that the journal records for an unhandled event.
    #[must_use]
    pub fn default_reason(&self) -> &str {
        &self.decisions.default.reason
    }

    /// Returns the SHA-256 hash of the canonical definition, in hex.
    #[must_use]
    pub fn definition_hash(&self) -> &str {
        &self.definition_hash
    }

    /// Returns the canonical JSON text of the definition.
    #[must_use]
    pub fn canonical_json(&self) -> &str {
        &self.canonical_json
    }
}

/// Creates one instance in the initial state of its definition.
///
/// The instance keeps the definition hash and the canonical text, so the
/// caller does not need the source file again.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the project is empty, and
/// [`AerieError::Storage`] when the insert fails.
pub async fn create(pool: &SqlitePool, project: &str, definition: &Definition) -> Result<String> {
    if project.trim().is_empty() {
        return Err(AerieError::Invalid("a workflow needs a project".to_owned()));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO workflow_instance \
             (id, project, state, definition_hash, definition_json, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(&id)
    .bind(project)
    .bind(definition.initial_state())
    .bind(definition.definition_hash())
    .bind(definition.canonical_json())
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Returns the recorded outcome for one activity, when the journal holds it.
async fn recorded_outcome(
    tx: &mut sqlx::SqliteConnection,
    workflow_id: &str,
    transition_number: i64,
) -> Result<Option<Outcome>> {
    let row = sqlx::query(
        "SELECT to_state, event, reason FROM workflow_event \
         WHERE workflow_id = $1 AND transition_number = $2",
    )
    .bind(workflow_id)
    .bind(transition_number)
    .fetch_optional(&mut *tx)
    .await?;
    row.map(|row| {
        Ok(Outcome {
            state: row.try_get("to_state")?,
            event: row.try_get("event")?,
            reason: row.try_get("reason")?,
        })
    })
    .transpose()
}

/// Applies one event to one instance.
///
/// The function is idempotent by (`workflow_id`, `transition_number`): a
/// second call with the same number returns the recorded outcome and writes
/// nothing. A guard that returns false leaves the state unchanged and returns
/// the refusal as the reason. An event that the current state does not accept
/// moves the instance to `decisions.default` and records its reason.
///
/// The state update and the journal insert are one transaction.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a value is empty or the number is not
/// positive, [`AerieError::NotFound`] when the instance does not exist,
/// [`AerieError::Integrity`] when the stored definition does not match its
/// hash, and [`AerieError::Storage`] when a query fails.
pub async fn advance(
    pool: &SqlitePool,
    workflow_id: &str,
    transition_number: i64,
    event: &str,
    actor: &str,
    facts: &Facts,
) -> Result<Outcome> {
    if transition_number <= 0 {
        return Err(AerieError::Invalid(
            "a transition number must be positive".to_owned(),
        ));
    }
    if event.trim().is_empty() {
        return Err(AerieError::Invalid("an event needs a name".to_owned()));
    }
    if actor.trim().is_empty() {
        return Err(AerieError::Invalid("an event needs an actor".to_owned()));
    }
    let mut tx = pool.begin().await?;
    if let Some(outcome) = recorded_outcome(&mut tx, workflow_id, transition_number).await? {
        tx.rollback().await?;
        return Ok(outcome);
    }
    let row = sqlx::query(
        "SELECT state, definition_hash, definition_json FROM workflow_instance WHERE id = $1",
    )
    .bind(workflow_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("workflow {workflow_id}")))?;
    let state: String = row.try_get("state")?;
    let stored_hash: String = row.try_get("definition_hash")?;
    let stored_json: String = row.try_get("definition_json")?;
    let definition = Definition::from_json(&stored_json)?;
    if definition.definition_hash() != stored_hash {
        return Err(AerieError::Integrity(format!(
            "workflow {workflow_id} holds a definition that does not match its hash"
        )));
    }
    let Some(current) = definition.states().get(&state) else {
        return Err(AerieError::Integrity(format!(
            "workflow {workflow_id} is in state {state}, which the definition does not hold"
        )));
    };
    let (to_state, reason) = match current.on.get(event) {
        Some(transition) => {
            if let Some(name) = transition.guard.as_deref() {
                let guard = guard_by_name(name).ok_or_else(|| {
                    AerieError::Integrity(format!(
                        "workflow {workflow_id} names unknown guard {name}"
                    ))
                })?;
                if !guard(facts) {
                    tx.rollback().await?;
                    return Ok(Outcome {
                        state: state.clone(),
                        event: event.to_owned(),
                        reason: format!("guard {name} refused the transition"),
                    });
                }
            }
            (transition.target.clone(), "transition accepted".to_owned())
        }
        None => (
            definition.default_target().to_owned(),
            definition.default_reason().to_owned(),
        ),
    };
    let now = now_unix();
    sqlx::query(
        "INSERT INTO workflow_event \
             (workflow_id, transition_number, from_state, to_state, event, actor, reason, \
              created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(workflow_id)
    .bind(transition_number)
    .bind(&state)
    .bind(&to_state)
    .bind(event)
    .bind(actor)
    .bind(&reason)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE workflow_instance SET state = $1, updated_at = $2 WHERE id = $3")
        .bind(&to_state)
        .bind(now)
        .bind(workflow_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Outcome {
        state: to_state,
        event: event.to_owned(),
        reason,
    })
}

/// Returns the journal of one instance, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the instance does not exist, and
/// [`AerieError::Storage`] when the query fails.
pub async fn events(pool: &SqlitePool, workflow_id: &str) -> Result<Vec<Event>> {
    let exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM workflow_instance WHERE id = $1")
            .bind(workflow_id)
            .fetch_optional(pool)
            .await?;
    if exists.is_none() {
        return Err(AerieError::NotFound(format!("workflow {workflow_id}")));
    }
    let rows = sqlx::query(&format!(
        "SELECT {COLUMNS} FROM workflow_event WHERE workflow_id = $1 \
         ORDER BY transition_number ASC"
    ))
    .bind(workflow_id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(event_from_row).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;
    use serde_json::json;

    fn definition_value() -> Value {
        json!({
            "initial": "AwaitingChecks",
            "states": {
                "AwaitingChecks": {
                    "actor": "check_author",
                    "capabilities": ["repo.write:tests", "criteria.read"],
                    "budget": {"tokens": 250000, "wallClockMin": 60, "toolCalls": 200},
                    "sla": {"dwellMin": 240, "onBreach": "DwellBreached"},
                    "on": {
                        "SubmitArtifact.RedChecks": {
                            "target": "Implementing",
                            "guard": "redChecksFailOnHeadAndSignedByAuthor"
                        },
                        "RaiseCriteriaGap": {"target": "Implementing"}
                    }
                },
                "Implementing": {
                    "actor": "implementer",
                    "on": {
                        "ProposeTransition.SelfVerifying": {
                            "target": "AwaitingChecks",
                            "guard": "ciRunExistsForHead"
                        }
                    }
                }
            },
            "decisions": {
                "default": {"target": "Implementing", "reason": "unmodeled-transition"}
            }
        })
    }

    fn load(value: &Value) -> Result<Definition> {
        Definition::from_json(&value.to_string())
    }

    fn passing_facts() -> Facts {
        Facts {
            ci_state: Some("failure".to_owned()),
            ci_commit: Some("abc".to_owned()),
            head_commit: Some("abc".to_owned()),
            checks_signed_by_author: true,
            evidence_hash_present: true,
            dwell_minutes: 10,
            dwell_limit_minutes: 5,
        }
    }

    async fn store() -> Store {
        Store::open_memory().await.unwrap()
    }

    async fn state_of(pool: &SqlitePool, id: &str) -> String {
        sqlx::query_scalar("SELECT state FROM workflow_instance WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn journal_count(pool: &SqlitePool, id: &str) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM workflow_event WHERE workflow_id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[test]
    fn an_empty_state_set_is_refused() {
        let error = load(&json!({
            "initial": "unclassified",
            "states": {},
            "decisions": {"default": {"target": "unclassified", "reason": "unmodeled"}}
        }))
        .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert!(error.to_string().contains("at least one state"));
    }

    #[test]
    fn a_transition_to_an_unknown_state_is_refused() {
        let mut value = definition_value();
        value["states"]["Implementing"]["on"]["ProposeTransition.SelfVerifying"]["target"] =
            json!("Nowhere");
        let error = load(&value).unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        let message = error.to_string();
        assert!(message.contains("Implementing"));
        assert!(message.contains("ProposeTransition.SelfVerifying"));
        assert!(message.contains("Nowhere"));
    }

    #[test]
    fn an_unknown_guard_is_refused() {
        let mut value = definition_value();
        value["states"]["Implementing"]["on"]["ProposeTransition.SelfVerifying"]["guard"] =
            json!("looksGoodToMe");
        let error = load(&value).unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        let message = error.to_string();
        assert!(message.contains("Implementing"));
        assert!(message.contains("ProposeTransition.SelfVerifying"));
        assert!(message.contains("looksGoodToMe"));
    }

    #[test]
    fn a_state_without_transitions_is_refused() {
        let mut value = definition_value();
        value["states"]["Implementing"]["on"] = json!({});
        let error = load(&value).unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert!(error.to_string().contains("Implementing"));
    }

    #[test]
    fn a_definition_without_a_default_is_refused() {
        let mut value = definition_value();
        value.as_object_mut().unwrap().remove("decisions");
        let error = load(&value).unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert!(error.to_string().contains("decisions.default"));
    }

    #[test]
    fn a_default_target_that_does_not_exist_is_refused() {
        let mut value = definition_value();
        value["decisions"]["default"]["target"] = json!("Nowhere");
        let error = load(&value).unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert!(error.to_string().contains("Nowhere"));
    }

    #[tokio::test]
    async fn a_transition_advances_and_writes_one_row() {
        let store = store().await;
        let definition = load(&definition_value()).unwrap();
        let id = create(store.pool(), "lobby", &definition).await.unwrap();
        assert_eq!(state_of(store.pool(), &id).await, "AwaitingChecks");

        let outcome = advance(
            store.pool(),
            &id,
            1,
            "SubmitArtifact.RedChecks",
            "check_author",
            &passing_facts(),
        )
        .await
        .unwrap();

        assert_eq!(outcome.state, "Implementing");
        assert_eq!(outcome.event, "SubmitArtifact.RedChecks");
        assert_eq!(state_of(store.pool(), &id).await, "Implementing");
        let events = events(store.pool(), &id).await.unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].transition_number, 1);
        assert_eq!(events[0].from_state, "AwaitingChecks");
        assert_eq!(events[0].to_state, "Implementing");
        assert_eq!(events[0].actor, "check_author");
    }

    #[tokio::test]
    async fn a_repeated_transition_number_returns_the_recorded_outcome() {
        let store = store().await;
        let definition = load(&definition_value()).unwrap();
        let id = create(store.pool(), "lobby", &definition).await.unwrap();
        let first = advance(
            store.pool(),
            &id,
            1,
            "SubmitArtifact.RedChecks",
            "check_author",
            &passing_facts(),
        )
        .await
        .unwrap();

        let second = advance(
            store.pool(),
            &id,
            1,
            "RaiseCriteriaGap",
            "implementer",
            &Facts::default(),
        )
        .await
        .unwrap();

        assert_eq!(first, second);
        assert_eq!(journal_count(store.pool(), &id).await, 1);
        assert_eq!(state_of(store.pool(), &id).await, "Implementing");
    }

    #[tokio::test]
    async fn a_false_guard_leaves_the_state_unchanged() {
        let store = store().await;
        let definition = load(&definition_value()).unwrap();
        let id = create(store.pool(), "lobby", &definition).await.unwrap();

        let outcome = advance(
            store.pool(),
            &id,
            1,
            "SubmitArtifact.RedChecks",
            "check_author",
            &Facts::default(),
        )
        .await
        .unwrap();

        assert_eq!(outcome.state, "AwaitingChecks");
        assert!(
            outcome
                .reason
                .contains("redChecksFailOnHeadAndSignedByAuthor")
        );
        assert_eq!(state_of(store.pool(), &id).await, "AwaitingChecks");
        assert_eq!(journal_count(store.pool(), &id).await, 0);
    }

    #[tokio::test]
    async fn an_unhandled_event_lands_on_the_default_target() {
        let store = store().await;
        let definition = load(&definition_value()).unwrap();
        let id = create(store.pool(), "lobby", &definition).await.unwrap();

        let outcome = advance(
            store.pool(),
            &id,
            1,
            "SomeUnknownEvent",
            "check_author",
            &Facts::default(),
        )
        .await
        .unwrap();

        assert_eq!(outcome.state, "Implementing");
        assert_eq!(outcome.event, "SomeUnknownEvent");
        assert_eq!(outcome.reason, "unmodeled-transition");
        let events = events(store.pool(), &id).await.unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].to_state, "Implementing");
        assert_eq!(events[0].reason, "unmodeled-transition");
    }

    #[test]
    fn the_hash_changes_when_a_target_changes() {
        let first = load(&definition_value()).unwrap();
        let mut value = definition_value();
        value["decisions"]["default"]["target"] = json!("AwaitingChecks");
        let second = load(&value).unwrap();
        assert_ne!(first.definition_hash(), second.definition_hash());
    }

    #[test]
    fn the_initial_state_is_the_declared_one() {
        let definition = load(&definition_value()).unwrap();
        assert_eq!(definition.initial_state(), "AwaitingChecks");
        assert_eq!(definition.default_target(), "Implementing");
    }

    #[test]
    fn the_initial_state_does_not_depend_on_the_names() {
        let mut value = definition_value();
        value["initial"] = json!("Implementing");
        let definition = load(&value).unwrap();
        assert_eq!(definition.initial_state(), "Implementing");
    }

    #[test]
    fn an_unknown_initial_state_is_refused() {
        let mut value = definition_value();
        value["initial"] = json!("Nowhere");
        let error = load(&value).unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert!(error.to_string().contains("Nowhere"), "{error}");
    }

    #[test]
    fn a_definition_without_an_initial_state_is_refused() {
        let mut value = definition_value();
        value.as_object_mut().unwrap().remove("initial");
        let error = load(&value).unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert!(error.to_string().contains("initial"), "{error}");
    }
}
