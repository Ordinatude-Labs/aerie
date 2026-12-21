//! The live agent sessions.
//!
//! A machine has at most one session. A second connect from the same machine
//! takes the slot and marks the earlier session stale, so a reconnecting agent
//! does not have to wait for a timeout, and a stolen token cannot run beside the
//! real agent without the real agent noticing on its next frame.
//!
//! The registry holds process state only. A hub restart drops every session, and
//! every agent reconnects.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Mutex;

use aerie_core::{MachineId, RequestId};

/// The number of recent request identifiers a session remembers.
///
/// A replayed frame inside a session is dropped. The set is small on purpose: it
/// catches an accident or a naive replay, not a patient attacker, and the
/// transport already gives one channel per machine.
const RECENT_IDS: usize = 64;

/// One live session.
#[derive(Debug)]
struct Slot {
    /// The epoch that owns the slot.
    epoch: u64,
    /// The most recent request identifiers, newest last.
    recent: VecDeque<RequestId>,
    /// Set to true when something outside the session wants it closed.
    ///
    /// A revocation has to reach a machine that is already connected, and the
    /// only channel to it is the session it holds. The sender lives in the slot
    /// and the session loop holds the receiver, so one call closes one socket.
    close: tokio::sync::watch::Sender<bool>,
}

/// The set of live sessions, keyed by machine.
///
/// It is a handle: cloning one gives another name for the same slots. The agent listener owns the
/// sessions and the API listener answers what the window asks about them, so the two have to be
/// looking at one registry rather than two that can disagree.
#[derive(Clone, Debug, Default)]
pub struct SessionRegistry {
    inner: std::sync::Arc<Mutex<Inner>>,
}

#[derive(Debug, Default)]
struct Inner {
    next_epoch: u64,
    slots: HashMap<String, Slot>,
}

/// The result of taking a session slot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionHandle {
    /// The machine that owns the slot.
    pub machine_id: String,
    /// The epoch of this session.
    pub epoch: u64,
    /// True when an earlier session was evicted.
    pub evicted: bool,
}

/// Why a frame was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameRefusal {
    /// A different session took the slot.
    Stale,
    /// The request identifier was already seen in this session.
    Replay,
}

impl SessionRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Closes every live session.
    ///
    /// A hub that loses its lease stops serving, and a session that stays open
    /// would keep answering from a hub that is no longer the hub. The slot stays
    /// in the registry until the session detaches, so a frame that arrives in
    /// between is still checked against the session that owns the slot.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when the lock is poisoned.
    pub fn close_all(&self) -> aerie_core::Result<usize> {
        let inner = self.inner.lock().map_err(|_| {
            aerie_core::AerieError::Internal("the session registry lock is poisoned".to_owned())
        })?;
        let mut closed = 0;
        for slot in inner.slots.values() {
            if slot.close.send(true).is_ok() {
                closed += 1;
            }
        }
        Ok(closed)
    }

    /// Takes the slot for a machine.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when the lock is poisoned.
    /// Takes the slot for a machine and returns the receiver that closes it.
    ///
    /// The receiver becomes ready when [`SessionRegistry::close`] is called for
    /// this machine. A session loop selects on it, so a revocation ends the socket
    /// without waiting for the machine to disconnect.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when the lock is poisoned.
    pub fn attach_with_close(
        &self,
        machine_id: &MachineId,
    ) -> aerie_core::Result<(SessionHandle, tokio::sync::watch::Receiver<bool>)> {
        let key = machine_id.to_string();
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| aerie_core::AerieError::Internal("session registry lock".to_owned()))?;
        inner.next_epoch += 1;
        let epoch = inner.next_epoch;
        let (close, receiver) = tokio::sync::watch::channel(false);
        let evicted = inner
            .slots
            .insert(
                key.clone(),
                Slot {
                    epoch,
                    recent: VecDeque::with_capacity(RECENT_IDS),
                    close,
                },
            )
            .is_some();
        Ok((
            SessionHandle {
                machine_id: key,
                epoch,
                evicted,
            },
            receiver,
        ))
    }

    /// Asks one machine's session to close, and returns true when it was open.
    ///
    /// The session ends as soon as its loop sees the signal. Nothing is served
    /// through the socket in between, because every request path checks the
    /// machine's state.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when the lock is poisoned.
    pub fn close(&self, machine_id: &str) -> aerie_core::Result<bool> {
        let inner = self
            .inner
            .lock()
            .map_err(|_| aerie_core::AerieError::Internal("session registry lock".to_owned()))?;
        let Some(slot) = inner.slots.get(machine_id) else {
            return Ok(false);
        };
        // A send failure means the receiver is gone, which means the session is
        // already closing.
        let _ = slot.close.send(true);
        Ok(true)
    }

    /// Releases the slot, when this session still owns it.
    ///
    /// Returns true when this session owned the slot and removed it, and false when a
    /// replacement already holds the machine's slot. The answer matters to cleanup: an
    /// evicted session must not forget the captures its replacement reported.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when the lock is poisoned.
    pub fn detach(&self, handle: &SessionHandle) -> aerie_core::Result<bool> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| aerie_core::AerieError::Internal("session registry lock".to_owned()))?;
        let owned = inner
            .slots
            .get(&handle.machine_id)
            .is_some_and(|slot| slot.epoch == handle.epoch);
        if owned {
            inner.slots.remove(&handle.machine_id);
        }
        Ok(owned)
    }

    /// Checks a frame against the slot.
    ///
    /// # Errors
    ///
    /// Returns a [`FrameRefusal`] when the session is stale or the identifier
    /// repeats.
    pub fn check_frame(
        &self,
        handle: &SessionHandle,
        request_id: RequestId,
    ) -> Result<(), FrameRefusal> {
        let Ok(mut inner) = self.inner.lock() else {
            return Err(FrameRefusal::Stale);
        };
        let Some(slot) = inner.slots.get_mut(&handle.machine_id) else {
            return Err(FrameRefusal::Stale);
        };
        if slot.epoch != handle.epoch {
            return Err(FrameRefusal::Stale);
        }
        if slot.recent.contains(&request_id) {
            return Err(FrameRefusal::Replay);
        }
        if slot.recent.len() == RECENT_IDS {
            slot.recent.pop_front();
        }
        slot.recent.push_back(request_id);
        Ok(())
    }

    /// Returns the number of live sessions.
    ///
    /// The fleet view and the tests are the callers. Until the UI exists, the
    /// tests are the only ones.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when the lock is poisoned.
    #[allow(dead_code)]
    pub fn len(&self) -> aerie_core::Result<usize> {
        let inner = self
            .inner
            .lock()
            .map_err(|_| aerie_core::AerieError::Internal("session registry lock".to_owned()))?;
        Ok(inner.slots.len())
    }

    /// Returns true when no machine is connected.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when the lock is poisoned.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> aerie_core::Result<bool> {
        Ok(self.len()? == 0)
    }

    /// Returns true when a live session holds this machine's slot.
    ///
    /// This is the fact a machine row cannot record, and [`crate::dispatch`] is the one place that
    /// pairs it with the row. A caller with a machine in hand asks here rather than guessing that
    /// an `active` row means an agent is listening.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when the lock is poisoned.
    pub fn is_connected(&self, machine: &str) -> aerie_core::Result<bool> {
        let inner = self.inner.lock().map_err(|_| {
            aerie_core::AerieError::Internal("the session registry lock is poisoned".to_owned())
        })?;
        Ok(inner.slots.contains_key(machine))
    }

    /// Returns the identifiers of the machines with a live session.
    ///
    /// A row in `machines` is what the hub has enrolled; a slot here is what it can talk to now.
    /// The window's machine read needs the second to tell "enrolled and connected" from "enrolled
    /// and gone", which are the same status in the row and different answers to a tool call.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when the lock is poisoned.
    pub fn connected(&self) -> aerie_core::Result<Vec<String>> {
        let inner = self.inner.lock().map_err(|_| {
            aerie_core::AerieError::Internal("the session registry lock is poisoned".to_owned())
        })?;
        Ok(inner.slots.keys().cloned().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_session_evicts_the_first() {
        let registry = SessionRegistry::new();
        let machine = MachineId::new();
        let first = registry.attach_with_close(&machine).unwrap().0;
        let second = registry.attach_with_close(&machine).unwrap().0;
        assert!(!first.evicted);
        assert!(second.evicted);
        assert_eq!(registry.len().unwrap(), 1);

        let id = RequestId::new();
        assert_eq!(registry.check_frame(&first, id), Err(FrameRefusal::Stale));
        assert!(registry.check_frame(&second, id).is_ok());
    }

    #[test]
    fn a_repeated_identifier_is_a_replay() {
        let registry = SessionRegistry::new();
        let handle = registry.attach_with_close(&MachineId::new()).unwrap().0;
        let id = RequestId::new();
        assert!(registry.check_frame(&handle, id).is_ok());
        assert_eq!(registry.check_frame(&handle, id), Err(FrameRefusal::Replay));
    }

    #[test]
    fn the_recent_set_is_bounded() {
        let registry = SessionRegistry::new();
        let handle = registry.attach_with_close(&MachineId::new()).unwrap().0;
        for _ in 0..(RECENT_IDS + 8) {
            assert!(registry.check_frame(&handle, RequestId::new()).is_ok());
        }
        assert_eq!(registry.len().unwrap(), 1);
    }

    #[test]
    fn a_detached_session_frees_the_slot() {
        let registry = SessionRegistry::new();
        let handle = registry.attach_with_close(&MachineId::new()).unwrap().0;
        registry.detach(&handle).unwrap();
        assert!(registry.is_empty().unwrap());
    }

    #[test]
    fn a_stale_detach_does_not_free_the_new_slot() {
        let registry = SessionRegistry::new();
        let machine = MachineId::new();
        let first = registry.attach_with_close(&machine).unwrap().0;
        let second = registry.attach_with_close(&machine).unwrap().0;
        assert!(
            !registry.detach(&first).unwrap(),
            "the evicted session owns nothing"
        );
        assert_eq!(registry.len().unwrap(), 1);
        assert!(
            registry.detach(&second).unwrap(),
            "the live session owns the slot"
        );
        assert!(registry.is_empty().unwrap());
    }
}
