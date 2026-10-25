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
}

/// The set of live sessions, keyed by machine.
#[derive(Debug, Default)]
pub struct SessionRegistry {
    inner: Mutex<Inner>,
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

    /// Takes the slot for a machine.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when the lock is poisoned.
    pub fn attach(&self, machine_id: &MachineId) -> aerie_core::Result<SessionHandle> {
        let key = machine_id.to_string();
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| aerie_core::AerieError::Internal("session registry lock".to_owned()))?;
        inner.next_epoch += 1;
        let epoch = inner.next_epoch;
        let evicted = inner
            .slots
            .insert(
                key.clone(),
                Slot {
                    epoch,
                    recent: VecDeque::with_capacity(RECENT_IDS),
                },
            )
            .is_some();
        Ok(SessionHandle {
            machine_id: key,
            epoch,
            evicted,
        })
    }

    /// Releases the slot, when this session still owns it.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when the lock is poisoned.
    pub fn detach(&self, handle: &SessionHandle) -> aerie_core::Result<()> {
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
        Ok(())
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_session_evicts_the_first() {
        let registry = SessionRegistry::new();
        let machine = MachineId::new();
        let first = registry.attach(&machine).unwrap();
        let second = registry.attach(&machine).unwrap();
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
        let handle = registry.attach(&MachineId::new()).unwrap();
        let id = RequestId::new();
        assert!(registry.check_frame(&handle, id).is_ok());
        assert_eq!(registry.check_frame(&handle, id), Err(FrameRefusal::Replay));
    }

    #[test]
    fn the_recent_set_is_bounded() {
        let registry = SessionRegistry::new();
        let handle = registry.attach(&MachineId::new()).unwrap();
        for _ in 0..(RECENT_IDS + 8) {
            assert!(registry.check_frame(&handle, RequestId::new()).is_ok());
        }
        assert_eq!(registry.len().unwrap(), 1);
    }

    #[test]
    fn a_detached_session_frees_the_slot() {
        let registry = SessionRegistry::new();
        let handle = registry.attach(&MachineId::new()).unwrap();
        registry.detach(&handle).unwrap();
        assert!(registry.is_empty().unwrap());
    }

    #[test]
    fn a_stale_detach_does_not_free_the_new_slot() {
        let registry = SessionRegistry::new();
        let machine = MachineId::new();
        let first = registry.attach(&machine).unwrap();
        let second = registry.attach(&machine).unwrap();
        registry.detach(&first).unwrap();
        assert_eq!(registry.len().unwrap(), 1);
        registry.detach(&second).unwrap();
        assert!(registry.is_empty().unwrap());
    }
}
