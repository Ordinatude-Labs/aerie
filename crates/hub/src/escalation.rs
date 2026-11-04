//! The escalation sweep: a review past its due time has to reach somebody.
//!
//! §7.45.6 asks for the escalation and `crates/store/src/reviews.rs` decides who is
//! told; this module is the part that runs without a person asking. It is one
//! function and a loop, and the loop exists because a deadline that is only checked
//! when somebody runs a command is a deadline that is checked by the person who
//! already remembered it.
//!
//! # One sweep, two callers
//!
//! `aerie-hub review escalate` calls [`sweep`] once, and the serving hub calls it on
//! [`PERIOD`]. Both go through the same code because two implementations of "who is
//! told" would drift, and the one that drifted would be the one nobody ran.
//!
//! # What it does not do
//!
//! The sweep writes the local notification row and a line on standard error, which
//! is what the `notify` command does for the local transport. It does not POST to a
//! sink: a sink belongs to the notification rules, which read the audit chain, and
//! this row is in that chain.

use std::sync::Arc;
use std::time::Duration;

use aerie_core::Result;
use serde_json::json;
use sqlx::AnyPool;

/// How often the serving hub sweeps.
///
/// One minute is short enough that a review past its due time reaches a person while
/// the work is still worth doing, and long enough that a hundred idle assignments
/// cost one query a minute. The store writes a level once, so the period cannot
/// produce a second notification for the same level however short it is.
pub const PERIOD: Duration = Duration::from_secs(60);

/// Sweeps every overdue review once and returns how many were escalated.
///
/// # Errors
///
/// Returns the store error when the query or a write fails. A single assignment that
/// loses a race to another sweep is skipped rather than failing the pass, because the
/// other sweep has already told somebody.
pub async fn sweep(pool: &AnyPool, now: i64) -> Result<usize> {
    let late = aerie_store::reviews::overdue(pool, now).await?;
    let mut escalated = 0;
    for assignment in late {
        let step = match aerie_store::reviews::escalate(pool, &assignment.assignment, now).await {
            Ok(step) => step,
            Err(aerie_core::AerieError::Busy(_)) => continue,
            Err(error) => return Err(error),
        };
        let note = crate::notify::Notification::new(
            "review.escalated",
            crate::notify::Severity::Warning,
            &step.summary,
            None,
        )?;
        eprintln!("{}", note.line());
        // No actor: nobody did this, the hub did. A name here would be a person
        // taking responsibility for a timer.
        aerie_store::append_audit(
            pool,
            None,
            None,
            "notification",
            &json!({
                "event": note.event,
                "severity": note.severity.as_str(),
                "summary": note.summary,
                "transport": "local",
                "assignment": step.assignment,
                "level": step.level.as_str(),
                "role": step.role,
                "project_id": step.project_id,
            }),
        )
        .await?;
        escalated += 1;
    }
    Ok(escalated)
}

/// Runs [`sweep`] every `period` for as long as the process serves.
///
/// A failed pass is logged and the loop continues: the next pass sees the same
/// assignments, and stopping the loop would turn a database blip into a review that
/// never escalates again.
pub async fn run(context: Arc<crate::transport::HubContext>, period: Duration) {
    let mut ticker = tokio::time::interval(period);
    // The first tick is immediate, which is what a hub that starts after an outage
    // wants: the assignments that went overdue while nothing was serving are told
    // about before the first minute is out.
    loop {
        ticker.tick().await;
        match sweep(context.store.pool(), aerie_core::now_unix()).await {
            Ok(0) => {}
            Ok(count) => tracing::info!(count, "the review sweep escalated overdue reviews"),
            Err(error) => tracing::warn!(%error, "the review sweep failed; the next pass retries"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    /// A store with a shared project, a reviewer, and one overdue assignment.
    async fn overdue_store() -> (Store, String) {
        let store = Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let actor = owner.user_id.to_string();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &actor)
            .await
            .unwrap();
        let project = aerie_store::projects::create(store.pool(), "shared")
            .await
            .unwrap();
        aerie_store::teams::share_project(store.pool(), &project.id, &team)
            .await
            .unwrap();
        let reviewer = aerie_store::users::create(
            store.pool(),
            "rev",
            "a long password 2",
            aerie_store::users::Role::Member,
        )
        .await
        .unwrap();
        let member =
            aerie_store::teams::add_member(store.pool(), &team, &reviewer.id.to_string(), "active")
                .await
                .unwrap();
        aerie_store::teams::bind(
            store.pool(),
            &team,
            &member,
            "reviewer",
            "project",
            &project.id,
            &actor,
        )
        .await
        .unwrap();
        aerie_store::reviews::define(
            store.pool(),
            &aerie_store::reviews::NewProcess {
                project_id: &project.id,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &actor,
            },
        )
        .await
        .unwrap();
        aerie_store::jobs::ensure_local_machine(store.pool(), "machine-1")
            .await
            .unwrap();
        let argv = vec!["true".to_owned()];
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: "machine-1",
                conversation_id: None,
                argv: &argv,
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: Some(&actor),
                container: None,
                secrets_json: "[]",
            },
            "job-1",
        )
        .await
        .unwrap();
        let process = aerie_store::reviews::process_of(store.pool(), &project.id)
            .await
            .unwrap();
        aerie_store::reviews::assign(
            store.pool(),
            &process.id,
            "job-1",
            &member,
            "reviewer",
            "",
            Some(aerie_core::now_unix() - 60),
        )
        .await
        .unwrap();
        (store, actor)
    }

    #[tokio::test]
    async fn a_sweep_climbs_the_levels_and_then_finds_nothing() {
        let (store, _actor) = overdue_store().await;
        let now = aerie_core::now_unix();
        assert_eq!(sweep(store.pool(), now).await.unwrap(), 1, "the first pass");
        assert_eq!(sweep(store.pool(), now).await.unwrap(), 1, "the owner pass");
        assert_eq!(
            sweep(store.pool(), now).await.unwrap(),
            0,
            "a fully escalated review was swept again"
        );
        // Two notification rows, one per level, and no third.
        let notes: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action = 'notification'")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(
            notes, 2,
            "the sweep wrote {notes} notifications for two levels"
        );
        store.close().await;
    }
}
