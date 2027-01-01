//! Coordination between a running guest and the copy of its disk for a snapshot.
//!
//! The thread that copies the disk and the device share a [`CopyGuard`]. Before each write, the
//! device checks whether the write would replace uncopied data. If so, the device holds the
//! request, and the thread copies these sectors next. A write therefore waits for a few steps of
//! the copy instead of the whole copy. Reads never wait.

use std::io;
use std::ops::Range;
use std::sync::{Arc, PoisonError};

use kiln_overlay::{SECTOR_SIZE, UncopiedSectors};

use crate::synchronization::{Event, Mutex, MutexGuard};

/// The maximum number of sectors in one step of a copy, equal to 1 MiB. A held write waits for the
/// current step to end. The value is smaller in tests, so that a copy of their small disks has
/// several steps.
const SECTORS_IN_STEP: u64 = if cfg!(test) {
    8
} else {
    (1 << 20) / SECTOR_SIZE
};

/// The state of a copy, shared by the copying thread and the device.
#[derive(Clone, Debug)]
pub struct CopyGuard(Arc<Shared>);

/// The shared part of a [`CopyGuard`].
#[derive(Debug)]
struct Shared {
    /// The progress of the copy.
    progress: Mutex<Progress>,
    /// Wakes the task of a device with a single queue when it can submit held writes.
    release: Event,
}

/// The progress of a copy.
#[derive(Debug)]
struct Progress {
    /// The uncopied sectors.
    uncopied: UncopiedSectors,
    /// Whether the device holds a write.
    has_held_writes: bool,
    /// Wake the tasks of a device with several queues. Each task needs its own event, because on
    /// macOS the first task that observes a signal takes it.
    wakeups: Vec<Arc<Event>>,
}

/// The order of a write and the copy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WriteOrder {
    /// The write replaces uncopied data and must wait.
    AfterCopy,
    /// The write does not replace uncopied data.
    Now,
    /// The copy has ended, so writes no longer need a check.
    CopyEnded,
}

impl CopyGuard {
    /// Returns the guard of a copy that has not started.
    pub(crate) fn new(uncopied: UncopiedSectors) -> io::Result<Self> {
        let progress = Progress {
            uncopied,
            has_held_writes: false,
            wakeups: Vec::new(),
        };
        Ok(Self(Arc::new(Shared {
            progress: Mutex::new(progress),
            release: Event::new()?,
        })))
    }

    /// Signals held writes to `wakeups`, the events of the tasks of a device with several queues,
    /// instead of the event of this guard.
    pub(crate) fn wake_tasks(&self, wakeups: &[Arc<Event>]) {
        self.progress().wakeups = wakeups.to_vec();
    }

    /// Returns whether a write to `sectors` must wait. If so, the device is woken after the next
    /// step of the copy, and must check again.
    pub(crate) fn order_write(&self, sectors: Range<u64>) -> WriteOrder {
        let mut progress = self.progress();
        if progress.uncopied.hold(sectors) {
            progress.has_held_writes = true;
            WriteOrder::AfterCopy
        } else if progress.uncopied.is_empty() {
            WriteOrder::CopyEnded
        } else {
            WriteOrder::Now
        }
    }

    /// Returns the sectors of the next step for which a write waits.
    pub(crate) fn next_urgent(&self) -> Option<Range<u64>> {
        self.progress().uncopied.next_urgent(SECTORS_IN_STEP)
    }

    /// Returns the sectors of the next step.
    pub(crate) fn next(&self) -> Option<Range<u64>> {
        self.progress().uncopied.next(SECTORS_IN_STEP)
    }

    /// Records that `sectors` have been copied.
    pub(crate) fn finish_step(&self, sectors: Range<u64>) {
        let mut progress = self.progress();
        progress.uncopied.remove(sectors);
        self.release(progress);
    }

    /// Ends the copy and releases all held writes.
    pub(crate) fn end(&self) {
        let mut progress = self.progress();
        progress.uncopied.clear();
        self.release(progress);
    }

    /// Returns whether the copy has ended.
    pub(crate) fn has_ended(&self) -> bool {
        self.progress().uncopied.is_empty()
    }

    /// Wakes the device if it holds writes.
    fn release(&self, mut progress: MutexGuard<'_, Progress>) {
        if progress.has_held_writes {
            progress.has_held_writes = false;
            if progress.wakeups.is_empty() {
                self.0.release.signal();
            }
            for wakeup in &progress.wakeups {
                wakeup.signal();
            }
        }
    }

    /// Returns a new descriptor of the event that signals that held writes may be submitted. A
    /// device with several queues uses [`Self::wake_tasks`] instead.
    pub(crate) fn duplicate(&self) -> io::Result<Event> {
        self.0.release.try_clone()
    }

    /// Returns the progress of the copy.
    fn progress(&self) -> MutexGuard<'_, Progress> {
        let progress = self.0.progress.lock();
        progress.unwrap_or_else(PoisonError::into_inner)
    }
}
