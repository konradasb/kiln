//! A file whose host has lost data, in place of `src/disk.rs`.

use std::collections::VecDeque;
use std::io;

use loom::sync::Mutex;
use loom::sync::atomic::{AtomicBool, Ordering};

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
}

impl Disk {
    /// Returns a disk whose next syncs fail with these errors.
    pub(crate) fn new(errors: &[io::ErrorKind]) -> Self {
        Self {
            file: Mutex::new(File {
                errors: errors.iter().copied().collect(),
                is_syncing: false,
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

    #[expect(clippy::unused_self, reason = "the production code has a method")]
    pub(crate) fn id(&self) -> &'static str {
        "model"
    }

    pub(crate) fn check_flush(&self) -> io::Result<()> {
        if self.has_unanswered_failure.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Other.into());
        }
        Ok(())
    }

    /// Only the VMM needs this record.
    #[expect(clippy::unused_self, reason = "the production code has a method")]
    pub(crate) fn note_failed_flush(&self) {}

    pub(crate) fn note_unanswered_failure(&self) {
        self.has_unanswered_failure.store(true, Ordering::Release);
    }
}
