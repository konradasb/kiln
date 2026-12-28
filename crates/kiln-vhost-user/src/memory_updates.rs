//! Changes of the guest memory under a running device.
//!
//! The memory of a guest changes when a pmem device is added or removed. The change concerns the
//! back end, which has a table of the memory. The thread that changes the memory increases the
//! version of the table, and wakes the task of the device, which sends the new table. Meanwhile,
//! the thread waits, so that the guest does not use an address that the back end does not know. A
//! back end that does not respond cannot block it for longer than its deadline.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use crate::BackEndError;

/// The version of the memory table, and that of the back end.
#[derive(Debug, Default)]
pub(crate) struct MemoryUpdates {
    /// The versions.
    versions: Mutex<Versions>,
    /// Signalled when the progress changes.
    is_changed: Condvar,
}

/// The versions of the memory table.
#[derive(Debug, Default)]
struct Versions {
    /// The number of changes so far.
    newest: u64,
    /// The table of the back end.
    progress: Progress,
}

/// The state of the table of the back end.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Progress {
    /// No back end uses the memory. The next one receives the newest table before it starts.
    #[default]
    Unused,
    /// The back end is receiving a table.
    Sending,
    /// The back end uses the table with this version.
    Used(u64),
}

impl MemoryUpdates {
    /// Returns the version of the current memory. The caller must read the memory afterwards.
    pub(crate) fn newest(&self) -> u64 {
        self.lock().newest
    }

    /// Records that the memory has changed. The caller must then wake the task.
    pub(crate) fn announce(&self) {
        let mut versions = self.lock();
        // 2^64 changes do not occur.
        versions.newest = versions.newest.saturating_add(1);
    }

    /// Sets the state of the table of the back end.
    pub(crate) fn report(&self, progress: Progress) {
        self.lock().progress = progress;
        self.is_changed.notify_all();
    }

    /// Waits until no back end uses an older table than the newest one.
    pub(crate) fn wait_until(&self, deadline: Instant) -> Result<(), BackEndError> {
        let mut versions = self.lock();
        let newest = versions.newest;
        loop {
            match versions.progress {
                Progress::Unused => return Ok(()),
                Progress::Used(version) if version >= newest => return Ok(()),
                Progress::Used(_) | Progress::Sending => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(BackEndError::Timeout {
                    request: "SET_MEM_TABLE",
                });
            }
            let result = self.is_changed.wait_timeout(versions, left);
            versions = result.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Locks the versions. Every change is a single assignment, so they are valid even after a
    /// panic.
    fn lock(&self) -> MutexGuard<'_, Versions> {
        self.versions.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
