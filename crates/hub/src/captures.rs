//! Captures that a machine reports as running.
//!
//! A capture is a local command on the machine that captures — `aerie-agent capture`, `audio`,
//! `video`, `clipboard`, `input` — and the person whose screen it is sees the line it prints
//! before it reads. What the interface could not show is that *another* machine is capturing: the
//! hub knew that a machine was online and nothing else.
//!
//! This is the hub's side of the answer. The agent reports `capture.state` on the session it
//! already holds, and the entries live here, in memory, for as long as they are true.
//!
//! # Why memory and not a table
//!
//! A capture is a fact about a live process on a live session. A row would outlive the session
//! that reported it, so a hub restart or an agent that died mid-capture would leave a banner
//! saying that a machine is capturing when nothing is. Memory is the store whose lifetime matches
//! the fact.
//!
//! Three things bound it, because an agent is a remote peer and a peer's claims have a size: eight
//! captures per machine, 256 across the fleet, and an entry that names its own end. An entry whose
//! `ends` has passed is not returned and is dropped the next time this module is asked, so an
//! agent that dies mid-capture leaves a banner for at most the life of its consent.
//!
//! # What a capture never carries
//!
//! The kind, the account the consent names, two times, and the machine's name. No frame, no file
//! name, no window title, no size, and nothing that was read. The banner says that the machine is
//! capturing, which is what an owner needs in order to go and look.

use aerie_protocol::messages::CaptureState;
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The most captures one machine may report at once.
pub const PER_MACHINE: usize = 8;

/// The most captures the hub holds across every machine.
pub const TOTAL: usize = 256;

/// One capture, as a reader of the admin route sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Active {
    /// The machine that is capturing.
    pub machine: String,
    /// `screen`, `audio`, `video`, `clipboard`, or `input`.
    pub kind: String,
    /// The account whose consent allows the capture.
    pub account: String,
    /// The second the capture started, in unix time.
    pub started: i64,
    /// The second the consent expires, in unix time.
    pub ends: i64,
}

/// What is held for one machine: its captures, keyed by kind and start.
type Held = BTreeMap<(String, i64), CaptureState>;

/// The captures the hub holds.
///
/// This is a struct rather than free functions over one global because a test needs its own: a
/// process-wide registry that every test shares is a registry whose tests fail when they run in
/// parallel, and the failure looks like a defect in the code under test.
#[derive(Debug, Default)]
pub struct Registry {
    /// The captures of every machine, keyed by machine identifier.
    entries: Mutex<BTreeMap<String, Held>>,
}

static CAPTURES: OnceLock<Registry> = OnceLock::new();

/// The hub's one registry.
#[must_use]
pub fn registry() -> &'static Registry {
    CAPTURES.get_or_init(Registry::default)
}

impl Registry {
    /// Records what one machine says about one capture.
    ///
    /// A frame that reports a capture as ended removes it, so the status is a statement about the
    /// capture and not a sequence of events: a frame lost on a reconnect is repaired by the next
    /// one, and an agent that sends the same frame twice changes nothing.
    ///
    /// An entry that would exceed [`PER_MACHINE`] or [`TOTAL`] is dropped with a warning. A
    /// machine that is capturing more than eight things at once is a machine whose agent is
    /// confused, and the banner is not the place to find that out.
    pub fn announce(&self, machine: &str, state: CaptureState) {
        let key = (state.kind.clone(), state.started);
        let mut entries = self.lock();
        if !state.active {
            if let Some(held) = entries.get_mut(machine) {
                held.remove(&key);
            }
            return;
        }
        let present = entries
            .get(machine)
            .is_some_and(|held| held.contains_key(&key));
        if !present {
            let total: usize = entries.values().map(BTreeMap::len).sum();
            if total >= TOTAL {
                tracing::warn!(machine, kind = %state.kind, "a capture report was dropped: the hub holds its limit");
                return;
            }
            if entries
                .get(machine)
                .is_some_and(|held| held.len() >= PER_MACHINE)
            {
                tracing::warn!(machine, kind = %state.kind, "a capture report was dropped: this machine holds its limit");
                return;
            }
        }
        entries
            .entry(machine.to_owned())
            .or_default()
            .insert(key, state);
    }

    /// Forgets everything one machine reported, which is what a closed session means.
    pub fn forget(&self, machine: &str) {
        self.lock().remove(machine);
    }

    /// Every capture that is running at `now`, ordered by machine and then by when it started.
    ///
    /// An entry whose consent has expired is dropped here rather than reported, because a banner
    /// that outlives the consent says that a machine is doing something it is no longer allowed to
    /// do.
    #[must_use]
    pub fn list(&self, now: i64) -> Vec<Active> {
        let mut entries = self.lock();
        let mut active = Vec::new();
        for (machine, held) in entries.iter_mut() {
            held.retain(|_, state| state.ends > now);
            for state in held.values() {
                active.push(Active {
                    machine: machine.clone(),
                    kind: state.kind.clone(),
                    account: state.account.clone(),
                    started: state.started,
                    ends: state.ends,
                });
            }
        }
        entries.retain(|_, held| !held.is_empty());
        active.sort_by(|left, right| {
            (&left.machine, left.started, &left.kind).cmp(&(
                &right.machine,
                right.started,
                &right.kind,
            ))
        });
        active
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Held>> {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// Records what one machine says about one capture, on the hub's registry.
pub fn announce(machine: &str, state: CaptureState) {
    registry().announce(machine, state);
}

/// Forgets one machine's captures on the hub's registry.
pub fn forget(machine: &str) {
    registry().forget(machine);
}

/// The captures that are running at `now`, on the hub's registry.
#[must_use]
pub fn list(now: i64) -> Vec<Active> {
    registry().list(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(kind: &str, started: i64, ends: i64) -> CaptureState {
        CaptureState {
            kind: kind.to_owned(),
            account: "ryan".to_owned(),
            active: true,
            started,
            ends,
        }
    }

    #[test]
    fn a_report_is_a_statement_and_not_an_event() {
        // Two agents send the same frame after a reconnect; the banner shows one capture.
        let captures = Registry::default();
        captures.announce("m-1", state("screen", 100, 200));
        captures.announce("m-1", state("screen", 100, 200));
        assert_eq!(captures.list(150).len(), 1);
        // Ended is the same key with the flag off, so it removes and never adds.
        let mut ended = state("screen", 100, 200);
        ended.active = false;
        captures.announce("m-1", ended.clone());
        assert!(captures.list(150).is_empty());
        // A frame that ends a capture nobody reported leaves nothing behind either.
        captures.announce("m-1", ended);
        assert!(captures.list(150).is_empty());
    }

    #[test]
    fn a_capture_that_outlives_its_consent_is_not_reported() {
        let captures = Registry::default();
        captures.announce("m-1", state("screen", 100, 200));
        assert_eq!(captures.list(199).len(), 1);
        assert!(
            captures.list(200).is_empty(),
            "the consent ended at 200, not after it"
        );
    }

    #[test]
    fn a_closed_session_forgets_what_the_machine_said() {
        let captures = Registry::default();
        captures.announce("m-1", state("screen", 100, 1_000));
        captures.announce("m-2", state("audio", 100, 1_000));
        captures.forget("m-1");
        let left = captures.list(150);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].machine, "m-2");
    }

    #[test]
    fn one_machine_holds_at_most_its_limit() {
        let captures = Registry::default();
        for index in 0..(PER_MACHINE + 3) {
            captures.announce("m-1", state("screen", 100 + index as i64, 1_000));
        }
        assert_eq!(captures.list(150).len(), PER_MACHINE);
    }

    #[test]
    fn two_kinds_on_one_machine_are_two_banners() {
        let captures = Registry::default();
        captures.announce("m-1", state("screen", 100, 1_000));
        captures.announce("m-1", state("audio", 100, 1_000));
        let active = captures.list(150);
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].machine, "m-1");
        assert!(
            active.iter().all(|entry| entry.account == "ryan"),
            "{active:?}"
        );
    }
}
