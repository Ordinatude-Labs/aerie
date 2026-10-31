//! The lease term a process acts under.
//!
//! Two hubs against one database is a supported deployment, and exactly one of
//! them serves at a time: the holder of the row named `hub` in `leases`, under a
//! term number that starts at one and counts takeovers (ADR 0014).
//!
//! A term is only useful if the rows a hub writes can be attributed to it after
//! the fact. Without that, a job dispatched by a hub whose lease had already
//! expired is indistinguishable from one dispatched by the hub that owned the
//! queue, and the failure look like a scheduling bug rather than a second writer.
//!
//! So the serving process puts its term here, and the store stamps it on the rows
//! that record an action: the audit chain, and a job at the moment it is
//! recorded. The slot is per process and set exactly once, after the lease is
//! taken and before the listener binds. A process that holds no term — the
//! command line, the standalone `api` listener — leaves it empty, and `NULL` in
//! those columns means what it says: this writer owned no term, so its rows are
//! the operator's and not a hub's.

use std::sync::RwLock;

/// One lease term: which process held it, and which term it was.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Term {
    /// The holder's identifier, as the lease row records it.
    pub hub_id: String,
    /// The term number. It starts at one and counts takeovers.
    pub epoch: i64,
}

/// The term this process holds, if any.
static TERM: RwLock<Option<Term>> = RwLock::new(None);

/// Serialises the tests that set the term.
///
/// The slot is per process, and a test binary runs its tests in parallel. Only
/// this module's own tests use it: the store's other tests take the term as a
/// parameter instead, because a lock cannot be held across an `await` and a test
/// that sets the slot and then writes a row has exactly that gap (plan §7.49.109,
/// §7.49.114).
#[cfg(test)]
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Takes the lock that serialises a test which sets the term.
///
/// # Errors
///
/// A poisoned lock is returned as an error only in this accessor; the guard is
/// what the caller wants, so a poisoned lock is recovered instead.
#[cfg(test)]
pub fn lock_for_test() -> std::sync::MutexGuard<'static, ()> {
    match TEST_LOCK.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Records the term this process acts under.
///
/// Called once by the serving process, after the lease is taken. A second call
/// replaces the term, which is what a test wants and what a takeover would mean
/// if a process could take a second term — it cannot, because a hub that loses
/// its lease stops serving.
pub fn set(hub_id: &str, epoch: i64) {
    let mut slot = match TERM.write() {
        Ok(slot) => slot,
        Err(poisoned) => poisoned.into_inner(),
    };
    *slot = Some(Term {
        hub_id: hub_id.to_owned(),
        epoch,
    });
}

/// Forgets the term, so a later write names none.
pub fn clear() {
    let mut slot = match TERM.write() {
        Ok(slot) => slot,
        Err(poisoned) => poisoned.into_inner(),
    };
    *slot = None;
}

/// Returns the term this process acts under, if it has one.
#[must_use]
pub fn current() -> Option<Term> {
    match TERM.read() {
        Ok(slot) => slot.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The slot is process-wide, so a test that sets it must clear it.
    struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            clear();
        }
    }

    #[test]
    fn a_process_that_holds_no_term_names_none() {
        let _lock = lock_for_test();
        let _guard = Guard;
        clear();
        assert_eq!(current(), None);
    }

    #[test]
    fn a_term_is_read_back_as_it_was_set() {
        let _lock = lock_for_test();
        let _guard = Guard;
        set("hub-1", 3);
        assert_eq!(
            current(),
            Some(Term {
                hub_id: "hub-1".to_owned(),
                epoch: 3
            })
        );
        clear();
        assert_eq!(current(), None);
    }
}
