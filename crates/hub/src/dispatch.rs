//! Which machine can take work.
//!
//! A machine row is a **decision** — enrolled, quarantined, revoked — and a session is a **fact**:
//! an agent is connected right now and can receive a job. The two answers differ. A supervisor
//! restarts a stopped agent within a few seconds, and until it does the row still says `active`;
//! choosing a machine by the row alone therefore queues work to an agent nobody is listening for,
//! where it waits out the job's own timeout and then looks like a command that hung.
//!
//! There is one definition in this module, [`targets`], and every place that chooses a machine uses
//! it: the window's computer start, the task dispatcher, the admin job queue, and the trigger
//! sources. Where two call sites need different *timing* they say so at the call site — a task waits
//! briefly for a session that is reconnecting ([`RECONNECT_GRACE`]) and a person's click does not —
//! but the predicate is the same one function.
//!
//! A hub that has no registry (an API listener that does not serve agents) genuinely cannot answer
//! the question. [`targets`] says so rather than guessing that a row marked `active` is connected;
//! the work is then either delegated to the process that has the registry or refused in a sentence a
//! person can act on.

use std::time::Duration;

use aerie_core::{AerieError, Result};
use aerie_store::jobs::MachineRow;
use sqlx::AnyPool;

use crate::session::SessionRegistry;

/// How long a dispatch waits for a session that is coming back.
///
/// The supervisor restarts a stopped agent, normally inside five seconds. Waiting that long keeps a
/// schedule or a webhook from failing over a reconnect the hub is already performing, without
/// letting a machine that is genuinely gone hold the dispatch open.
pub const RECONNECT_GRACE: Duration = Duration::from_secs(5);

/// How often the wait looks at the registry again.
const RECONNECT_POLL: Duration = Duration::from_millis(200);

/// The sentence a refusal uses when the hub cannot see any sessions at all.
///
/// It names the cause, not a machine, because there is no machine in this answer: this process is
/// not the one the agents connect to.
pub const NO_REGISTRY: &str = "this hub has no live session registry, so it cannot tell which machine \
     is connected; run the work in the process that serves the agents";

/// The sentence a dispatch uses when no machine is connected.
pub const NO_TARGET: &str =
    "no machine is connected to this hub; start an agent on a machine first";

/// The sentence a refusal uses for one machine that is enrolled and active but has no agent.
#[must_use]
pub fn no_session(machine: &str) -> String {
    format!(
        "machine {machine} is enrolled and active, but no agent is connected to it; start the \
         agent on {machine} and try again"
    )
}

/// The machines that can take work now: the row says `active` and a session holds the slot.
///
/// This is the one definition. A row that is `active` with no session is not a target, and neither
/// is a session for a row that was quarantined or revoked: the first would send work nowhere and the
/// second would send it to a machine an operator has taken out of service.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when this process has no registry, because then the question has
/// no answer here, and [`AerieError::Internal`] when the registry's lock is poisoned.
pub async fn targets(
    pool: &AnyPool,
    sessions: Option<&SessionRegistry>,
) -> Result<Vec<MachineRow>> {
    let Some(sessions) = sessions else {
        return Err(AerieError::Config(NO_REGISTRY.to_owned()));
    };
    let connected = sessions.connected()?;
    let rows = aerie_store::jobs::list_machines(pool).await?;
    Ok(rows
        .into_iter()
        .filter(|row| row.status == "active" && connected.iter().any(|id| id == &row.id))
        .collect())
}

/// The first machine that can take work, waiting up to `grace` for a session that is returning.
///
/// The wait is only useful while a row says `active`: a session cannot make a `pending`,
/// `quarantined`, or `revoked` row a target, so there is nothing to wait for in that case. A caller
/// that must not wait passes [`Duration::ZERO`] and gets the same predicate without the delay.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when this process has no registry.
pub async fn first(
    pool: &AnyPool,
    sessions: Option<&SessionRegistry>,
    grace: Duration,
) -> Result<Option<MachineRow>> {
    let Some(sessions) = sessions else {
        return Err(AerieError::Config(NO_REGISTRY.to_owned()));
    };
    let started = std::time::Instant::now();
    loop {
        let rows = aerie_store::jobs::list_machines(pool).await?;
        let connected = sessions.connected()?;
        let mut any_active = false;
        for row in rows {
            if row.status != "active" {
                continue;
            }
            any_active = true;
            if connected.iter().any(|id| id == &row.id) {
                return Ok(Some(row));
            }
        }
        let waited = started.elapsed();
        if !any_active || waited >= grace {
            return Ok(None);
        }
        tokio::time::sleep(RECONNECT_POLL.min(grace - waited)).await;
    }
}

/// Waits up to `grace` for a live session for one machine.
///
/// Returns false when the wait ended without one. It does not look at the row: the caller has
/// already decided the row may take work, and this answers only the question the row cannot.
///
/// # Errors
///
/// Returns [`AerieError::Internal`] when the registry's lock is poisoned.
pub async fn wait_for_session(
    sessions: &SessionRegistry,
    machine: &str,
    grace: Duration,
) -> Result<bool> {
    let started = std::time::Instant::now();
    loop {
        if sessions.is_connected(machine)? {
            return Ok(true);
        }
        let waited = started.elapsed();
        if waited >= grace {
            return Ok(false);
        }
        tokio::time::sleep(RECONNECT_POLL.min(grace - waited)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_core::MachineId;
    use aerie_store::Store;

    const MACHINE: &str = "00000000-0000-0000-0000-000000000001";

    async fn store() -> Store {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        aerie_store::test_support::insert_machine(store.pool(), MACHINE).await;
        store
    }

    fn attach(sessions: &SessionRegistry, machine: &str) -> crate::session::SessionHandle {
        let id = MachineId::parse(machine).unwrap();
        sessions.attach_with_close(&id).unwrap().0
    }

    #[tokio::test]
    async fn an_active_row_with_no_session_is_not_a_target() {
        // The case that failed before: the row was the whole answer, so this machine was handed
        // work and no agent was there to read it.
        let store = store().await;
        let sessions = SessionRegistry::new();

        let found = targets(store.pool(), Some(&sessions)).await.unwrap();

        assert!(found.is_empty(), "{found:?}");
        let first = first(store.pool(), Some(&sessions), Duration::ZERO)
            .await
            .unwrap();
        assert!(first.is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn a_session_makes_an_active_row_a_target() {
        let store = store().await;
        let sessions = SessionRegistry::new();
        let handle = attach(&sessions, MACHINE);

        let found = targets(store.pool(), Some(&sessions)).await.unwrap();

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, MACHINE);
        sessions.detach(&handle).unwrap();
        assert!(
            targets(store.pool(), Some(&sessions))
                .await
                .unwrap()
                .is_empty(),
            "a detached session stopped being a target"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_session_does_not_make_a_quarantined_row_a_target() {
        let store = store().await;
        let sessions = SessionRegistry::new();
        let _handle = attach(&sessions, MACHINE);
        aerie_store::jobs::set_machine_status(store.pool(), MACHINE, "quarantined")
            .await
            .unwrap();

        assert!(
            targets(store.pool(), Some(&sessions))
                .await
                .unwrap()
                .is_empty(),
            "the row's decision outranks a session"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_hub_without_a_registry_says_so() {
        let store = store().await;

        let error = targets(store.pool(), None).await.unwrap_err();

        assert_eq!(error.message(), NO_REGISTRY);
        store.close().await;
    }

    #[tokio::test]
    async fn a_wait_finds_a_session_that_is_returning() {
        let store = store().await;
        let sessions = SessionRegistry::new();
        let attached = sessions.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            attach(&attached, MACHINE);
        });

        let found = first(store.pool(), Some(&sessions), Duration::from_secs(2))
            .await
            .unwrap();

        assert_eq!(found.map(|row| row.id), Some(MACHINE.to_owned()));
        store.close().await;
    }
}
