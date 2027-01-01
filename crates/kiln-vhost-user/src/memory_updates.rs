//! Changes in the use of the guest memory under a running device.
//!
//! The memory of a guest changes when a pmem device is added or removed. The change concerns the
//! back end, which has a table of the memory. The same applies to the start and the end of the
//! write log, for example during a snapshot. The thread that requests the change records it here,
//! and wakes the task of the device, which informs the back end. Meanwhile, the thread waits, so
//! that the guest does not use an address that the back end does not know, and no write is missing
//! in the log. A back end that does not respond cannot block the thread for longer than its
//! deadline.

use std::sync::PoisonError;
use std::time::Instant;

use crate::BackEndError;
use crate::message::Request;
use crate::synchronization::{Condvar, Mutex, MutexGuard};

/// The requested use of the guest memory, and that of the back end.
#[derive(Debug, Default)]
pub(crate) struct MemoryUpdates {
    /// The state.
    state: Mutex<State>,
    /// Signalled when the progress changes.
    is_changed: Condvar,
}

/// The requested use of the guest memory, and that of the back end.
#[derive(Debug, Default)]
struct State {
    /// The requested use.
    newest: MemoryUse,
    /// The use of the back end.
    progress: Progress,
}

/// The use of the guest memory by a back end.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct MemoryUse {
    /// The number of changes so far.
    pub(crate) version: u64,
    /// The version with the newest memory table.
    pub(crate) table: u64,
    /// Whether the back end has to log its writes.
    pub(crate) is_logged: bool,
}

/// The state of the back end.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Progress {
    /// No back end uses the memory. The next one receives the newest settings before it starts.
    #[default]
    Unused,
    /// The back end is receiving a change.
    Sending,
    /// The back end uses the memory according to this version.
    Used(u64),
}

impl MemoryUpdates {
    /// Returns the requested use of the memory.
    pub(crate) fn newest(&self) -> MemoryUse {
        self.lock().newest
    }

    /// Records that a back end is about to use the memory in the requested way, and returns that
    /// way. The caller must read the memory afterwards. A change that this use lacks is announced
    /// later, and its thread then waits for the back end.
    pub(crate) fn begin_use(&self) -> MemoryUse {
        let mut state = self.lock();
        state.progress = Progress::Sending;
        state.newest
    }

    /// Records that the memory has changed. The caller must then wake the task.
    pub(crate) fn announce(&self) {
        let newest = &mut self.lock().newest;
        // 2^64 changes do not occur.
        newest.version = newest.version.saturating_add(1);
        newest.table = newest.version;
    }

    /// Records whether the back end has to log its writes. The caller must then wake the task.
    pub(crate) fn log_writes(&self, is_logged: bool) {
        let newest = &mut self.lock().newest;
        if newest.is_logged != is_logged {
            newest.version = newest.version.saturating_add(1);
            newest.is_logged = is_logged;
        }
    }

    /// Sets the state of the back end.
    pub(crate) fn report(&self, progress: Progress) {
        self.lock().progress = progress;
        self.is_changed.notify_all();
    }

    /// Waits until no back end uses the memory according to an older version than the newest one.
    pub(crate) fn wait_until(&self, deadline: Instant) -> Result<(), BackEndError> {
        let mut state = self.lock();
        let newest = state.newest;
        loop {
            match state.progress {
                Progress::Unused => return Ok(()),
                Progress::Used(version) if version >= newest.version => return Ok(()),
                Progress::Used(_) | Progress::Sending => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let request = if newest.table == newest.version {
                    Request::Memory
                } else {
                    Request::WriteLog
                };
                return Err(BackEndError::Timeout {
                    request: request.name(),
                });
            }
            let result = self.is_changed.wait_timeout(state, left);
            state = result.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Locks the state. Its parts are valid in every combination, even after a panic.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
