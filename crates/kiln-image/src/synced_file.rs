//! The descriptor with which the VMM makes the writes of a guest durable.
//!
//! Linux reports a write error once for each open file, and then treats the lost data as written.
//! The next sync succeeds. A failure is therefore recorded, because a repeated snapshot or
//! migration would otherwise succeed although data was lost. The same applies to a failed flush of
//! the guest, whose error the host may not report to the VMM.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use thiserror::Error;

use crate::synchronization::{AtomicBool, Condvar, Event, Mutex, MutexGuard};

/// The file of a writable image for syncs by the VMM.
#[derive(Debug)]
pub struct SyncedFile {
    /// The file.
    file: File,
    /// Whether the flushes of the guest use the same open file.
    serves_guest: bool,
    /// Whether a sync has failed.
    has_failed: AtomicBool,
    /// The syncs in flight.
    syncs: Mutex<Syncs>,
    /// Signalled when no sync is in flight any more.
    have_ended: Condvar,
    /// Whether a flush of the guest has failed.
    has_failed_flush: AtomicBool,
    /// Whether a flush of the guest has failed without a response.
    has_unanswered_failure: AtomicBool,
}

/// The syncs by the VMM in flight.
#[derive(Debug, Default)]
struct Syncs {
    /// The number of syncs.
    count: usize,
    /// The events to signal when no sync is in flight any more.
    waiting: Vec<Arc<Event>>,
}

/// What is known after a successful sync for a flush of the guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlushState {
    /// All writes before the flush are durable.
    Durable,
    /// A sync by the VMM, which is still in flight, may have consumed the error of the flush.
    Unconfirmed,
}

/// Error after a failed sync: an unknown part of the image may be lost.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("a previous sync of the disk failed, so data may be lost")]
struct SyncFailed;

impl SyncedFile {
    /// Returns the file for syncs. `serves_guest` is whether it is the same open file as the one
    /// that the guest uses.
    pub(crate) fn new(file: File, serves_guest: bool) -> Self {
        Self {
            file,
            serves_guest,
            has_failed: AtomicBool::new(false),
            syncs: Mutex::new(Syncs::default()),
            have_ended: Condvar::new(),
            has_failed_flush: AtomicBool::new(false),
            has_unanswered_failure: AtomicBool::new(false),
        }
    }

    /// Returns whether the flushes of the guest use the same open file.
    pub(crate) fn serves_guest(&self) -> bool {
        self.serves_guest
    }

    /// Makes the file durable with `sync`.
    ///
    /// # Errors
    ///
    /// Fails if `sync` fails, or if an earlier one or a flush of the guest has failed.
    pub fn sync_with(&self, sync: impl FnOnce(&File) -> io::Result<()>) -> io::Result<()> {
        self.check_syncs()?;
        self.begin_sync();
        let synced = sync(&self.file);
        // A flush that sees no sync in flight also sees this failure.
        if synced.is_err() {
            self.has_failed.store(true, Ordering::Release);
        }
        self.end_sync();
        synced?;
        // A flush at the same time may have consumed the error.
        self.check_syncs()
    }

    /// Checks that no sync and no flush of the guest has failed.
    pub(crate) fn check_syncs(&self) -> io::Result<()> {
        if self.has_failed_flush.load(Ordering::Acquire) {
            return Err(io::Error::other(SyncFailed));
        }
        self.check()
    }

    /// Records that a flush of the guest has failed.
    pub(crate) fn note_failed_flush(&self) {
        self.has_failed_flush.store(true, Ordering::Release);
    }

    /// Records that a flush of the guest has failed, but that the guest receives no response.
    pub(crate) fn note_unanswered_failure(&self) {
        self.note_failed_flush();
        self.has_unanswered_failure.store(true, Ordering::Release);
    }

    /// Checks after a successful sync for a flush of the guest that nothing else has consumed an
    /// error that the flush must report. The result is unconfirmed while the VMM syncs the same
    /// open file. `wakeup` is then signalled at the end of that sync, and the caller must check
    /// again.
    pub(crate) fn check_flush(&self, wakeup: Option<&Arc<Event>>) -> io::Result<FlushState> {
        self.check_answers()?;
        if self.serves_guest {
            let mut syncs = self.syncs();
            if syncs.count > 0 {
                let is_new = |wakeup: &&Arc<Event>| {
                    let mut waiting = syncs.waiting.iter();
                    !waiting.any(|waiting| Arc::ptr_eq(waiting, wakeup))
                };
                let wakeup = wakeup.filter(is_new).cloned();
                syncs.waiting.extend(wakeup);
                return Ok(FlushState::Unconfirmed);
            }
            drop(syncs);
            self.check()?;
        }
        Ok(FlushState::Durable)
    }

    /// Does the same as [`Self::check_flush`], but waits for the end of the sync by the VMM.
    pub(crate) fn confirm_flush(&self) -> io::Result<()> {
        if self.serves_guest {
            let mut syncs = self.syncs();
            while syncs.count > 0 {
                let waited = self.have_ended.wait(syncs);
                syncs = waited.unwrap_or_else(PoisonError::into_inner);
            }
            drop(syncs);
            self.check()?;
        }
        self.check_answers()
    }

    /// Checks that the guest has received a response to each failed flush.
    fn check_answers(&self) -> io::Result<()> {
        if self.has_unanswered_failure.load(Ordering::Acquire) {
            return Err(io::Error::other(SyncFailed));
        }
        Ok(())
    }

    /// Records the start of a sync.
    fn begin_sync(&self) {
        let mut syncs = self.syncs();
        syncs.count = syncs.count.saturating_add(1);
    }

    /// Records the end of a sync, and wakes the flushes that wait for it.
    fn end_sync(&self) {
        let mut syncs = self.syncs();
        syncs.count = syncs.count.saturating_sub(1);
        if syncs.count == 0 {
            for wakeup in syncs.waiting.drain(..) {
                wakeup.signal();
            }
            self.have_ended.notify_all();
        }
    }

    /// Returns the syncs in flight.
    fn syncs(&self) -> MutexGuard<'_, Syncs> {
        self.syncs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Checks that no sync has failed.
    fn check(&self) -> io::Result<()> {
        if self.has_failed.load(Ordering::Acquire) {
            return Err(io::Error::other(SyncFailed));
        }
        Ok(())
    }
}

impl AsFd for SyncedFile {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}
