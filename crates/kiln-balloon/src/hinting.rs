//! Free page hinting: the driver names all free memory at once, when the host requests it.
//!
//! The host starts a run by writing a new command ID to the registers. The driver allocates blocks
//! of free memory and sends each of them as a hint, between a buffer with the command ID and one
//! with [`STOP`]. It keeps the blocks until the host writes [`DONE`].
//!
//! **A hint can be out of date when it arrives.** Under memory pressure, Linux takes blocks back
//! without notice, and can have written to them already. This module therefore only collects hints,
//! and discards no memory. The caller must also determine which pages were written since the start
//! of the run.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kiln_memory::{GuestMemory, RamRange};
use kiln_units::ByteSize;
use kiln_virtio::{Chain, QueueError};

/// The command that ends a run. The driver sends it too, after its last hint.
pub(crate) const STOP: u32 = 0;

/// The command that returns the hinted memory to the driver.
pub(crate) const DONE: u32 = 1;

/// The lowest command ID of a run.
pub(crate) const FIRST_RUN: u32 = 2;

/// The maximum number of ranges that are stored for a run. Linux hints blocks of 4 MiB, so this is
/// sufficient for 256 GiB even if no two blocks are adjacent. Further hints are ignored.
const MAX_RANGES: usize = 1 << 16;

/// The progress of a run.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Run {
    /// No run is active. Hints are ignored.
    #[default]
    None,
    /// The driver has not started the run. Hints belong to an earlier run.
    Requested {
        /// The command ID of the run.
        command: u32,
    },
    /// The driver is sending hints.
    Started,
    /// The driver has sent all hints.
    Ended,
}

/// A run and its hints.
#[derive(Debug, Default)]
struct Hints {
    /// The progress of the run.
    run: Run,
    /// The hinted memory.
    ranges: Vec<RamRange>,
}

/// The hinting runs of a device: the host waits here for the hints that the task receives.
#[derive(Debug, Default)]
pub(crate) struct HintingRuns {
    /// The current run.
    hints: Mutex<Hints>,
    /// Signalled when a run ends.
    has_ended: Condvar,
}

impl HintingRuns {
    /// Starts a run with this command ID, which `announce` sends to the driver. Returns all hints
    /// once the driver has completed the run, or the hints received so far after the timeout.
    pub(crate) fn run(
        &self,
        command: u32,
        announce: impl FnOnce(),
        timeout: Duration,
    ) -> Vec<RamRange> {
        *self.hints() = Hints {
            run: Run::Requested { command },
            ranges: Vec::new(),
        };
        announce();
        let is_active = |hints: &mut Hints| hints.run != Run::Ended;
        let waited = self
            .has_ended
            .wait_timeout_while(self.hints(), timeout, is_active);
        let (mut hints, _) = waited.unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *hints).ranges
    }

    /// Receives a buffer from the driver, which contains a command ID or hints.
    ///
    /// # Errors
    ///
    /// Fails if the command ID is not in RAM.
    pub(crate) fn receive(&self, memory: &GuestMemory, chain: &Chain) -> Result<u32, QueueError> {
        let mut readable = chain.readable();
        let command = if readable.size() == ByteSize::ZERO {
            None
        } else {
            Some(u32::from_le(readable.read(memory)?))
        };
        let mut hints = self.hints();
        if let Some(command) = command {
            hints.run = hints.run.after(command);
            if hints.run == Run::Ended {
                self.has_ended.notify_all();
            }
        }
        if hints.run == Run::Started {
            for buffer in chain.writable().parts() {
                hints.add(RamRange {
                    start: buffer.address,
                    size: buffer.size,
                });
            }
        }
        Ok(0)
    }

    /// Returns the current run. No thread panics while it holds the lock.
    fn hints(&self) -> MutexGuard<'_, Hints> {
        self.hints.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Run {
    /// Returns the progress after the driver has sent this command ID.
    fn after(self, received: u32) -> Self {
        match self {
            Self::Requested { command } if command == received => Self::Started,
            Self::Started if received == STOP => Self::Ended,
            other => other,
        }
    }
}

impl Hints {
    /// Adds a range, and merges it with the previous one if they are adjacent.
    fn add(&mut self, range: RamRange) {
        if let Some(last) = self.ranges.last_mut()
            && let Some(size) = last.size.checked_add(range.size)
        {
            if last.start.checked_add(last.size) == Some(range.start) {
                last.size = size;
                return;
            }
            if range.start.checked_add(range.size) == Some(last.start) {
                *last = RamRange {
                    start: range.start,
                    size,
                };
                return;
            }
        }
        if self.ranges.len() < MAX_RANGES {
            self.ranges.push(range);
        }
    }
}
