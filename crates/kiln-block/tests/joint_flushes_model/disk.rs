//! A file whose host has lost data, in place of `src/disk.rs`.

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;

use kiln_image::FlushState;
use loom::sync::Mutex;
use loom::sync::atomic::{AtomicBool, Ordering};

use crate::synchronization::Event;

/// The disk of all queues.
#[derive(Debug)]
pub(crate) struct Disk {
    /// The file.
    file: Mutex<File>,
    /// Whether the driver has received the answer to a failed request.
    pub(crate) has_reported: AtomicBool,
    /// Whether an error was consumed without an answer.
    has_unanswered_failure: AtomicBool,
}

/// The state of the host for the open file.
#[derive(Debug)]
struct File {
    /// The errors of the next syncs, each of which is reported only once. The data was lost before
    /// the model begins.
    errors: VecDeque<io::ErrorKind>,
    /// Whether a sync is in flight.
    is_syncing: bool,
    /// The sync by the VMM, which shares the open file with the guest if the file is passed.
    sync_by_vmm: SyncByVmm,
}

/// A sync by the VMM, like that in `SyncedFile`, which has a model of its own.
#[derive(Debug, Default)]
struct SyncByVmm {
    /// Whether the sync is in flight.
    is_in_flight: bool,
    /// Whether the sync has received an error.
    has_failed: bool,
    /// The events to signal at its end.
    waiting: Vec<Arc<Event>>,
}

impl Disk {
    /// Returns a disk whose next syncs fail with these errors.
    pub(crate) fn new(errors: &[io::ErrorKind]) -> Self {
        Self {
            file: Mutex::new(File {
                errors: errors.iter().copied().collect(),
                is_syncing: false,
                sync_by_vmm: SyncByVmm::default(),
            }),
            has_reported: AtomicBool::new(false),
            has_unanswered_failure: AtomicBool::new(false),
        }
    }

    /// Submits a sync. Two syncs at the same time could not both report the same lost data.
    pub(crate) fn begin_sync(&self) {
        let mut file = self.file.lock().unwrap();
        assert!(!file.is_syncing, "two syncs are in flight");
        file.is_syncing = true;
    }

    /// Ends the sync in flight with its result.
    pub(crate) fn end_sync(&self) -> io::Result<u32> {
        let mut file = self.file.lock().unwrap();
        file.is_syncing = false;
        file.errors
            .pop_front()
            .map_or(Ok(0), |kind| Err(kind.into()))
    }

    /// Syncs the file for the VMM.
    pub(crate) fn sync_by_vmm(&self) {
        self.file.lock().unwrap().sync_by_vmm.is_in_flight = true;
        // The host reports the error before the VMM has recorded it.
        let error = self.file.lock().unwrap().errors.pop_front();
        let sync = &mut self.file.lock().unwrap().sync_by_vmm;
        sync.has_failed = error.is_some();
        sync.is_in_flight = false;
        sync.waiting.drain(..).for_each(|wakeup| wakeup.signal());
    }

    #[expect(clippy::unused_self, reason = "the production code has a method")]
    pub(crate) fn id(&self) -> &'static str {
        "model"
    }

    pub(crate) fn check_flush(&self, wakeup: Option<&Arc<Event>>) -> io::Result<FlushState> {
        if self.has_unanswered_failure.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Other.into());
        }
        let mut file = self.file.lock().unwrap();
        let sync = &mut file.sync_by_vmm;
        if sync.is_in_flight {
            sync.waiting.extend(wakeup.cloned());
            return Ok(FlushState::Unconfirmed);
        }
        if sync.has_failed {
            return Err(io::ErrorKind::Other.into());
        }
        Ok(FlushState::Durable)
    }

    /// Only the VMM needs this record.
    #[expect(clippy::unused_self, reason = "the production code has a method")]
    pub(crate) fn note_failed_flush(&self) {}

    pub(crate) fn note_unanswered_failure(&self) {
        self.has_unanswered_failure.store(true, Ordering::Release);
    }
}
