//! Policy what-if replay.
//!
//! The question this answers is the one an operator asks before changing a
//! policy: which of the actions that already ran would this bundle have allowed,
//! asked about, or refused? The answer comes from replaying the recorded
//! argument vectors through the decision pipeline twice, once with the bundle in
//! force and once with the proposed bundle, and comparing the two verdicts.
//!
//! Nothing is written except one audit row that records the query, its size, and
//! the hash of the proposed bundle. No job changes, no approval is spent, and no
//! policy row is touched, so a what-if run has no effect on what the fleet may do.

use aerie_core::{AerieError, Result};
use aerie_policy::bundle::PolicyBundle;
use aerie_policy::capability::CapabilitySet;
use aerie_policy::classifier::Classified;
use aerie_policy::decision::Decision;
use aerie_policy::engine::{PolicyEngine, Request};
use serde::Serialize;
use sqlx::AnyPool;

/// How many actions a replay reads at most.
///
/// The last actions are the ones an operator is thinking about, and a bound keeps
/// the command honest about what it looked at.
pub const MAX_REPLAY: i64 = 1000;

/// What one policy says about one recorded action.
#[derive(Clone, Debug, Serialize)]
pub struct Verdict {
    /// The verdict name: `allow`, `ask`, or `deny`.
    pub verdict: String,
    /// Why, in the words that the pipeline used.
    pub reason: String,
}

impl Verdict {
    fn of(decision: &Decision) -> Self {
        match decision {
            Decision::Allow { reason } => Self {
                verdict: "allow".to_owned(),
                reason: reason.clone(),
            },
            Decision::Ask { reason, .. } => Self {
                verdict: "ask".to_owned(),
                reason: reason.clone(),
            },
            Decision::Deny { reason, .. } => Self {
                verdict: "deny".to_owned(),
                reason: reason.clone(),
            },
        }
    }
}

/// One action whose verdict the proposed bundle would change.
#[derive(Clone, Debug, Serialize)]
pub struct Change {
    /// The job whose argument vector this is.
    pub job: String,
    /// The machine the job was for.
    pub machine: String,
    /// The argument vector, as it was recorded.
    pub argv: Vec<String>,
    /// The risk class that the row recorded when the job ran.
    pub stored_risk: String,
    /// The status that the row recorded.
    pub stored_status: String,
    /// What the bundle in force says now.
    pub current: Verdict,
    /// What the proposed bundle would say.
    pub proposed: Verdict,
}

/// The result of one replay.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    /// How many recorded actions were read.
    pub considered: usize,
    /// How many the proposed bundle would allow where the current one does not.
    pub newly_allowed: usize,
    /// How many the proposed bundle would send to a human.
    pub newly_asked: usize,
    /// How many the proposed bundle would refuse.
    pub newly_denied: usize,
    /// The hash of the proposed bundle, so a report names the policy it tested.
    pub proposed_sha256: String,
    /// The identifier and version of the proposed bundle.
    pub proposed_bundle: String,
    /// The changes, most recent first.
    pub changes: Vec<Change>,
}

/// One recorded action, as the replay reads it.
struct Recorded {
    job: String,
    machine: String,
    argv: Vec<String>,
    risk: String,
    status: String,
}

/// Replays the last actions against a proposed bundle.
///
/// `proposed` is the bundle to test. The bundle in force is
/// [`crate::cli::DEFAULT_POLICY_BUNDLE`], which is the same bundle that the queue
/// and the agent use.
///
/// # Errors
///
/// Returns a storage error when the actions cannot be read, and an invalid error
/// when a recorded argument vector is not readable or a capability set cannot be
/// built.
pub async fn replay(
    pool: &AnyPool,
    limit: i64,
    machine: Option<&str>,
    proposed: &PolicyBundle,
) -> Result<Report> {
    if !(1..=MAX_REPLAY).contains(&limit) {
        return Err(AerieError::Invalid(format!(
            "a replay reads between 1 and {MAX_REPLAY} actions, not {limit}"
        )));
    }
    let recorded = read(pool, limit, machine).await?;
    let in_force = PolicyBundle::from_json(crate::cli::DEFAULT_POLICY_BUNDLE)?;

    let mut report = Report {
        considered: recorded.len(),
        newly_allowed: 0,
        newly_asked: 0,
        newly_denied: 0,
        proposed_sha256: proposed.sha256_hex()?,
        proposed_bundle: format!("{} {}", proposed.bundle, proposed.version),
        changes: Vec::new(),
    };

    for action in recorded {
        // Each machine has its own capability set, and a capability is not a
        // policy: a bundle cannot grant one that the machine does not hold, so
        // the replay uses the set the machine actually has.
        let capabilities = match aerie_store::capabilities::list(pool, &action.machine).await {
            Ok(names) => CapabilitySet::from_names(&names)?,
            Err(_) => CapabilitySet::baseline(),
        };
        // The capability an action needs comes from its risk class, and the risk
        // class comes from the classifier. A hard deny has no risk class and no
        // bundle can lift it, so it is not a change.
        let now_engine = PolicyEngine::new(&in_force, &capabilities);
        let classified = now_engine.classify(&action.argv)?;
        let Classified::Class(risk) = classified else {
            continue;
        };
        let request = Request {
            argv: &action.argv,
            capability: aerie_policy::engine::exec_capability(risk),
        };
        let now = now_engine.decide(&request)?;
        let would = PolicyEngine::new(proposed, &capabilities).decide(&request)?;
        if Verdict::of(&now).verdict == Verdict::of(&would).verdict {
            continue;
        }
        match Verdict::of(&would).verdict.as_str() {
            "allow" => report.newly_allowed += 1,
            "ask" => report.newly_asked += 1,
            _ => report.newly_denied += 1,
        }
        report.changes.push(Change {
            job: action.job,
            machine: action.machine,
            argv: action.argv,
            stored_risk: action.risk,
            stored_status: action.status,
            current: Verdict::of(&now),
            proposed: Verdict::of(&would),
        });
    }

    aerie_store::append_audit(
        pool,
        None,
        None,
        "policy.whatif",
        &serde_json::json!({
            "considered": report.considered,
            "newly_allowed": report.newly_allowed,
            "newly_asked": report.newly_asked,
            "newly_denied": report.newly_denied,
            "proposed": report.proposed_sha256,
            "bundle": report.proposed_bundle,
            "machine": machine,
        }),
    )
    .await?;
    Ok(report)
}

/// Reads the last recorded actions.
async fn read(pool: &AnyPool, limit: i64, machine: Option<&str>) -> Result<Vec<Recorded>> {
    let rows = sqlx::query(
        "SELECT id, machine_id, argv_json, risk_class, status FROM jobs \
         WHERE ($1 IS NULL OR machine_id = $1) \
         ORDER BY created_at DESC, rowid DESC LIMIT $2",
    )
    .bind(machine)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut actions = Vec::with_capacity(rows.len());
    for row in rows {
        use sqlx::Row;
        let argv_json: String = row.try_get("argv_json")?;
        let argv: Vec<String> = serde_json::from_str(&argv_json).map_err(|e| {
            AerieError::Invalid(format!("the recorded argument vector is not a list: {e}"))
        })?;
        actions.push(Recorded {
            job: row.try_get("id")?,
            machine: row.try_get("machine_id")?,
            argv,
            risk: row.try_get("risk_class")?,
            status: row.try_get("status")?,
        });
    }
    Ok(actions)
}

/// Renders a report as the lines that the command prints.
#[must_use]
pub fn render(report: &Report) -> Vec<String> {
    let mut lines = vec![format!(
        "{} actions read against {}: {} would be allowed where they are not now, \
         {} would need an approval, {} would be refused",
        report.considered,
        report.proposed_bundle,
        report.newly_allowed,
        report.newly_asked,
        report.newly_denied
    )];
    for change in &report.changes {
        lines.push(format!(
            "{} on {}: {} -> {}\n  recorded as {} {}\n  {}\n  now: {}\n  proposed: {}",
            change.job,
            change.machine,
            change.current.verdict,
            change.proposed.verdict,
            change.stored_risk,
            change.stored_status,
            change.argv.join(" "),
            change.current.reason,
            change.proposed.reason
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    use aerie_policy::bundle::PolicyBundle;

    async fn store_with_jobs() -> (aerie_store::Store, String) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let machine = aerie_core::MachineId::new().to_string();
        aerie_store::test_support::insert_machine(store.pool(), &machine).await;
        // A machine with no capability rows may run nothing, so a replay over one
        // reports no changes for the uninteresting reason.
        for name in ["proc.exec.read", "proc.exec.write"] {
            aerie_store::capabilities::grant(store.pool(), &machine, name)
                .await
                .unwrap();
        }
        for argv in [
            vec!["git".to_owned(), "status".to_owned()],
            vec!["git".to_owned(), "commit".to_owned()],
        ] {
            insert_job(&store, &machine, &argv).await;
        }
        (store, machine)
    }

    async fn insert_job(store: &aerie_store::Store, machine: &str, argv: &[String]) {
        let id = aerie_core::RequestId::new().to_string();
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: machine,
                conversation_id: None,
                argv,
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R1",
                network_policy: "none",
                requested_by: None,
                container: None,
                secrets_json: "[]",
            },
            &id,
        )
        .await
        .unwrap();
    }

    /// A bundle that refuses what the bundle in force allows.
    ///
    /// The fixture uses one rule and one mode, so the change it makes is a change
    /// to the bundle and not to a capability: an action that needs a capability
    /// the machine does not hold is refused by both bundles and would read as no
    /// change at all.
    fn bundle_with_deny() -> PolicyBundle {
        PolicyBundle::from_json(
            r#"{
                "bundle": "proposed",
                "version": "2.0.0",
                "mode": "read_only",
                "path_roots": [],
                "protected_paths": [],
                "rules": [
                    {
                        "id": "deny-git-write",
                        "priority": 50,
                        "effect": "deny",
                        "binary": "git",
                        "arg_globs": ["commit*"]
                    }
                ]
            }"#,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn a_deny_rule_names_the_action_it_would_stop() {
        let (store, _machine) = store_with_jobs().await;
        let report = replay(store.pool(), 10, None, &bundle_with_deny())
            .await
            .unwrap();
        assert_eq!(report.considered, 2);
        assert_eq!(report.changes.len(), 1, "the git read should not change");
        let change = &report.changes[0];
        assert_eq!(change.argv[1], "commit");
        assert_eq!(change.current.verdict, "ask");
        assert_eq!(change.proposed.verdict, "deny");
        assert_eq!(change.stored_risk, "R1");
        assert_eq!(report.newly_denied, 1);
        store.close().await;
    }

    #[tokio::test]
    async fn a_replay_leaves_every_recorded_row_alone() {
        let (store, _machine) = store_with_jobs().await;
        let before: Vec<(String, String, String)> =
            sqlx::query_as("SELECT id, status, risk_class FROM jobs ORDER BY id")
                .fetch_all(store.pool())
                .await
                .unwrap();
        let _ = replay(store.pool(), 10, None, &bundle_with_deny())
            .await
            .unwrap();
        let after: Vec<(String, String, String)> =
            sqlx::query_as("SELECT id, status, risk_class FROM jobs ORDER BY id")
                .fetch_all(store.pool())
                .await
                .unwrap();
        assert_eq!(before, after, "the replay changed a job row");

        // The query itself is audited, and the audit row holds no command.
        let row: (String,) =
            sqlx::query_as("SELECT detail_json FROM audit_events WHERE action = 'policy.whatif'")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert!(row.0.contains("newly_denied"));
        assert!(!row.0.contains("commit"), "the audit row kept a command");
        store.close().await;
    }

    #[tokio::test]
    async fn the_same_bundle_changes_nothing() {
        let (store, _machine) = store_with_jobs().await;
        let in_force = PolicyBundle::from_json(crate::cli::DEFAULT_POLICY_BUNDLE).unwrap();
        let report = replay(store.pool(), 10, None, &in_force).await.unwrap();
        assert_eq!(report.considered, 2);
        assert!(report.changes.is_empty(), "a bundle differs from itself");
        store.close().await;
    }

    #[tokio::test]
    async fn a_limit_outside_the_bound_is_refused() {
        let (store, _machine) = store_with_jobs().await;
        let error = replay(store.pool(), 0, None, &bundle_with_deny())
            .await
            .expect_err("zero is not a replay size");
        assert_eq!(error.code(), "invalid");
        store.close().await;
    }

    #[tokio::test]
    async fn a_machine_filter_reads_one_machine() {
        let (store, machine) = store_with_jobs().await;
        let other = aerie_core::MachineId::new().to_string();
        aerie_store::test_support::insert_machine(store.pool(), &other).await;
        insert_job(&store, &other, &["git".to_owned(), "commit".to_owned()]).await;
        let report = replay(store.pool(), 10, Some(&machine), &bundle_with_deny())
            .await
            .unwrap();
        assert_eq!(report.considered, 2, "the filter read another machine");
        store.close().await;
    }
}
