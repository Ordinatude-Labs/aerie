//! Cooperative cancellation for a turn that is already running.
//!
//! A stop is a request, not a kill: the loop reads a cancellation token at its boundaries — before
//! a model ask and before each tool call — and returns [`AerieError::Cancelled`] naming what did not
//! run. A provider call that is already in flight is aborted by dropping its future, because the
//! loop selects on the token beside it. A tool call that is already running finishes: the hub has no
//! way to reach into a container or a host command and undo half of it, and pretending otherwise
//! would leave a transcript that disagrees with what happened.
//!
//! The token is a flag plus a watch channel: the flag makes the boundary checks cheap and safe in a
//! plain `AsyncFn` context, and the channel lets `tokio::select!` wake a turn that is waiting on a
//! provider instead of polling.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aerie_core::AerieError;

/// A cancellation signal shared by the window's route and the turn it wants to stop.
#[derive(Clone, Debug)]
pub struct Cancel {
    flag: Arc<AtomicBool>,
    sender: Arc<tokio::sync::watch::Sender<bool>>,
    receiver: tokio::sync::watch::Receiver<bool>,
}

impl Default for Cancel {
    fn default() -> Self {
        Self::new()
    }
}

impl Cancel {
    /// A token that is not cancelled.
    #[must_use]
    pub fn new() -> Self {
        let (sender, receiver) = tokio::sync::watch::channel(false);
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            sender: Arc::new(sender),
            receiver,
        }
    }

    /// Asks the turn to stop at its next boundary, and wakes it if it is waiting on a provider.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        // The send fails only when every receiver is gone, which means the turn has already ended.
        let _ = self.sender.send(true);
    }

    /// True once [`cancel`](Self::cancel) has been called.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Resolves when the token is cancelled, or immediately when it already is.
    ///
    /// This is the future `tokio::select!` races against a provider call.
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let mut receiver = self.receiver.clone();
        while !*receiver.borrow_and_update() {
            if receiver.changed().await.is_err() {
                return;
            }
        }
    }
}

/// The turns this hub can stop, keyed by the run id the window reads from the trace.
///
/// At most one turn is current at a time in practice, but the map is keyed because a second window
/// or a scheduled turn may overlap it. A run that has ended is removed, so a late stop cannot land
/// on the next turn.
#[derive(Debug, Default)]
pub struct Cancels {
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    tokens: HashMap<String, Cancel>,
    current: Option<String>,
}

impl Cancels {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes `run_id` the current turn and remembers its token.
    pub fn register(&self, run_id: &str, token: Cancel) {
        let mut inner = self.lock();
        inner.tokens.insert(run_id.to_owned(), token);
        inner.current = Some(run_id.to_owned());
    }

    /// Stops one run, or the current one when no id is named.
    ///
    /// Returns the run id that was stopped, or `None` when the named run is not in flight.
    pub fn cancel(&self, run_id: Option<&str>) -> Option<String> {
        let inner = self.lock();
        let id = match run_id {
            Some(want) => inner.tokens.contains_key(want).then(|| want.to_owned())?,
            None => inner.current.clone()?,
        };
        inner.tokens.get(&id)?.cancel();
        Some(id)
    }

    /// Forgets a run that has ended, with or without having been stopped.
    pub fn finish(&self, run_id: &str) {
        let mut inner = self.lock();
        inner.tokens.remove(run_id);
        if inner.current.as_deref() == Some(run_id) {
            inner.current = None;
        }
    }

    /// True when a turn is in flight right now.
    #[must_use]
    pub fn has_current(&self) -> bool {
        self.lock().current.is_some()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A poisoned registry must not turn a stop into a panic: the turn is still running, and the
        // next cancel attempt is more useful than a crashed listener.
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// True when an error is the loop's cooperative stop rather than a refusal or a failure.
#[must_use]
pub fn is_cancelled(error: &AerieError) -> bool {
    matches!(error, AerieError::Cancelled(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_current_turn_can_be_stopped_by_id_or_by_current() {
        let cancels = Cancels::new();
        let token = Cancel::new();
        cancels.register("run-1", token.clone());
        assert!(cancels.has_current());
        assert_eq!(cancels.cancel(None).as_deref(), Some("run-1"));
        assert!(token.is_cancelled());
        // A second stop is still the same run and is harmless.
        assert_eq!(cancels.cancel(Some("run-1")).as_deref(), Some("run-1"));
        // An unknown run is not the current one.
        assert_eq!(cancels.cancel(Some("run-9")), None);
    }

    #[test]
    fn a_finished_run_is_forgotten_so_a_late_stop_cannot_hit_the_next_turn() {
        let cancels = Cancels::new();
        let first = Cancel::new();
        cancels.register("run-1", first.clone());
        cancels.finish("run-1");
        assert!(!cancels.has_current());
        assert_eq!(cancels.cancel(None), None);
        assert!(!first.is_cancelled());

        let second = Cancel::new();
        cancels.register("run-2", second.clone());
        // A stop that names the old run does not touch the new one.
        assert_eq!(cancels.cancel(Some("run-1")), None);
        assert!(!second.is_cancelled());
    }

    #[tokio::test]
    async fn waiting_on_a_token_wakes_when_it_is_cancelled() {
        let token = Cancel::new();
        let waiter = token.clone();
        let handle = tokio::spawn(async move { waiter.cancelled().await });
        // Yield so the waiter reaches `changed()` before the signal.
        tokio::task::yield_now().await;
        token.cancel();
        handle.await.unwrap();
        // An already-cancelled token resolves at once, not on a second signal.
        token.cancelled().await;
    }
}
