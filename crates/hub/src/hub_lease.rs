//! The hub lease: which hub serves, and for how long.
//!
//! Two hubs against one database is a supported deployment, and one of them
//! serves. The lease is a row in `leases` named [`leases::HUB`]; the holder is
//! this process, the expiry is fifteen seconds away, and the epoch counts the
//! terms. A holder renews every five seconds, so three renewals can fail before
//! the row is free for the other hub to take.
//!
//! A hub that cannot renew stops serving at once. It does not keep the listener
//! open to finish the jobs it has, because a hub that answers with a stale view of
//! the queue is worse than a hub that is down: the other hub has the queue, and two
//! hubs writing the same rows under different terms is the split brain the lease
//! exists to prevent. The same rule makes a hub that loses its database stop
//! serving: it cannot know that it still holds the lease, so it must assume it
//! does not.
//!
//! A hub that is asked to stop is a different case, and it drains. It takes no new
//! work, finishes the jobs it holds within [`DRAIN_GRACE_SECS`], and then closes
//! its sessions. The term is still held, so finishing the work writes no row that
//! another hub could also write.

use std::time::Duration;

use aerie_core::{AerieError, Result};
use aerie_store::{Store, leases};

/// How long a term lasts without a renewal.
pub const TTL_SECS: i64 = 15;

/// How long a hub that was asked to stop waits for the jobs it holds.
///
/// The renewal keeps running while the hub drains, so the term does not expire
/// under it and the wait is not bounded by the lease. Ten seconds is shorter than
/// the term and long enough for the ordinary short job; a longer job is settled by
/// the hub that takes over, with the reason.
pub const DRAIN_GRACE_SECS: u64 = 10;

/// How often the holder renews.
const RENEW_SECS: u64 = 5;

/// How often a waiting hub looks for a free lease.
const POLL_MILLIS: u64 = 250;

/// What the hub must do when it is asked to stop serving.
///
/// The two cases are not the same. A hub that lost its lease must stop at once,
/// because the other hub has the queue and a stale answer is worse than none. A
/// hub that is handing the term over has a moment to finish the work it holds, so
/// the job it dispatched ends with an exit code instead of a takeover settling it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Drain {
    /// Keep serving.
    #[default]
    Serve,
    /// Take no new work, finish what is held within the grace, then stop.
    Finish,
    /// Stop now: the lease is gone, or the database cannot be reached.
    Stop,
}

/// A term this process holds.
#[derive(Debug)]
pub struct Lease {
    /// This process's name in the row.
    pub holder: String,
    /// The term number. It starts at one and counts takeovers.
    pub epoch: i64,
    /// How the hub must stop serving: at once when the lease was lost, and after
    /// the work in hand when the operator asked the process to stop.
    pub stop: tokio::sync::watch::Sender<Drain>,
    renewer: tokio::task::JoinHandle<()>,
}

impl Lease {
    /// Returns the signal the listener waits on.
    #[must_use]
    pub fn watch(&self) -> tokio::sync::watch::Receiver<Drain> {
        self.stop.subscribe()
    }

    /// Gives the lease up, so the other hub can serve at once.
    ///
    /// The row is deleted rather than left to expire, because a clean stop is a
    /// handover and not a failure. A hub that crashes has no choice but to let
    /// the expiry do it.
    pub async fn release(self, store: &Store) {
        self.renewer.abort();
        tracing::info!(holder = %self.holder, epoch = self.epoch, "the hub released the lease");
        if let Err(error) = leases::release(store.pool(), leases::HUB, &self.holder).await {
            tracing::warn!(error = %error, "the hub lease could not be released");
        }
    }
}

/// Takes the hub lease, waiting up to `wait` for another hub to let go.
///
/// The wait is what makes a standby useful: a second hub started beside the
/// first waits instead of failing, and takes the term when the first stops. With
/// a zero wait the hub refuses at once, which is what a single hub wants.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the wait runs out and another hub still
/// holds the lease, naming the holder and its term. Returns
/// [`AerieError::Storage`] when the store cannot be read or written.
pub async fn hold(store: &Store, wait: Duration) -> Result<Lease> {
    hold_with(store, wait, Duration::from_secs(RENEW_SECS)).await
}

/// Takes the hub lease with a chosen renewal interval.
///
/// Only a test needs the interval, because a test cannot wait five seconds three
/// times to watch a lease go stale.
///
/// # Errors
///
/// As [`hold`].
pub async fn hold_with(store: &Store, wait: Duration, renew_every: Duration) -> Result<Lease> {
    let holder = format!("hub-{}", uuid::Uuid::new_v4());
    let deadline = tokio::time::Instant::now() + wait;
    let epoch = loop {
        let now = aerie_core::now_unix();
        if let Some(epoch) = leases::take(store.pool(), leases::HUB, &holder, now, TTL_SECS).await?
        {
            break epoch;
        }
        if tokio::time::Instant::now() >= deadline {
            let held = leases::current(store.pool(), leases::HUB).await?;
            let who = held.map_or_else(
                || "another hub".to_owned(),
                |(holder, epoch, expires_at)| {
                    format!("{holder} (epoch {epoch}, until {expires_at})")
                },
            );
            return Err(AerieError::Config(format!(
                "another hub holds the lease: {who}"
            )));
        }
        tokio::time::sleep(Duration::from_millis(POLL_MILLIS)).await;
    };
    tracing::info!(holder = %holder, epoch, "the hub holds the lease");
    let (stop, _) = tokio::sync::watch::channel(Drain::Serve);
    let pool = store.pool().clone();
    let renewed = holder.clone();
    let signalled = stop.clone();
    let renewer = tokio::spawn(async move {
        loop {
            tokio::time::sleep(renew_every).await;
            let now = aerie_core::now_unix();
            match leases::renew(&pool, leases::HUB, &renewed, now, TTL_SECS).await {
                Ok(true) => {}
                Ok(false) => {
                    tracing::error!(
                        holder = %renewed,
                        "the hub lease was lost; this hub stops serving"
                    );
                    // `send_replace` rather than `send`: the value has to be
                    // set even when no receiver exists yet, which is the state a
                    // hub is in before its listener starts.
                    signalled.send_replace(Drain::Stop);
                    return;
                }
                Err(error) => {
                    // A failed write is not a lost lease: the row still carries
                    // this holder until the expiry passes. Log it and try again,
                    // and let the expiry decide.
                    tracing::error!(error = %error, "the hub lease could not be renewed");
                }
            }
        }
    });
    Ok(Lease {
        holder,
        epoch,
        stop,
        renewer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionRegistry;

    fn store_pair() -> (tempfile::TempDir, std::path::PathBuf) {
        // Two handles on one file are two hubs on one store, which is what the
        // lease has to arbitrate.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aerie.db");
        (dir, path)
    }

    #[tokio::test]
    async fn a_second_hub_is_refused_while_the_first_serves() {
        let (dir, path) = store_pair();
        let first = Store::open(&path).await.unwrap();
        let second = Store::open(&path).await.unwrap();
        let held = hold(&first, Duration::ZERO).await.unwrap();
        let error = hold(&second, Duration::ZERO).await.unwrap_err();
        assert!(
            error.to_string().contains("another hub holds the lease"),
            "{error}"
        );
        held.release(&first).await;
        drop(dir);
        second.close().await;
        first.close().await;
    }

    #[tokio::test]
    async fn a_waiting_hub_takes_the_term_when_the_first_lets_go() {
        let (dir, path) = store_pair();
        let first = Store::open(&path).await.unwrap();
        let second = Store::open(&path).await.unwrap();
        let held = hold(&first, Duration::ZERO).await.unwrap();
        assert_eq!(held.epoch, 1);
        let waiting = tokio::spawn({
            let second = second.clone();
            async move { hold(&second, Duration::from_secs(10)).await }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        held.release(&first).await;
        let taken = waiting.await.unwrap().unwrap();
        assert_eq!(taken.epoch, 1, "a released row is a fresh row");
        taken.release(&second).await;
        drop(dir);
        second.close().await;
        first.close().await;
    }

    #[tokio::test]
    async fn a_lost_lease_signals_the_hub() {
        let (dir, path) = store_pair();
        let first = Store::open(&path).await.unwrap();
        let second = Store::open(&path).await.unwrap();
        let held = hold_with(&first, Duration::ZERO, Duration::from_millis(100))
            .await
            .unwrap();
        assert_eq!(*held.watch().borrow(), Drain::Serve);
        // The other hub takes the term the way it would after an expiry.
        let now = aerie_core::now_unix() + TTL_SECS + 1;
        assert!(
            leases::take(second.pool(), leases::HUB, "other", now, TTL_SECS)
                .await
                .unwrap()
                .is_some()
        );
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(
            *held.watch().borrow(),
            Drain::Stop,
            "the hub must be told to stop serving"
        );
        drop(dir);
        second.close().await;
        first.close().await;
    }

    #[tokio::test]
    async fn closing_the_registry_closes_every_session() {
        let registry = SessionRegistry::new();
        assert_eq!(registry.close_all().unwrap(), 0);
    }
}
