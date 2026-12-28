//! Regular checks of the files that a running guest accesses as memory.
//!
//! If such a file is truncated, a vCPU can hang without an event
//! ([`GuestMemory::check_file_sizes`]). A notification by the kernel would not need a timer, but
//! the number of notification groups of a user is limited to 128 by default.

use std::time::{Duration, Instant};

use kiln_memory::GuestMemory;

use super::{Phase, StopReason, Vm};

/// The time between two checks. A check takes about a microsecond, and wakes up an idle thread.
const INTERVAL: Duration = Duration::from_secs(5);

impl Vm {
    /// Returns the time until the next call of [`Self::take_events`] that is necessary without an
    /// event. Returns `None` if there is no need for one.
    #[must_use]
    pub fn time_to_next_check(&self) -> Option<Duration> {
        self.memory_to_check()?;
        Some(INTERVAL.saturating_sub(self.files_checked.elapsed()))
    }

    /// Checks the files if it is time to do so, and ends the VM if one of them was truncated.
    pub(super) fn check_files(&mut self) {
        let Some(memory) = self.memory_to_check() else {
            return;
        };
        if self.files_checked.elapsed() < INTERVAL {
            return;
        }
        let result = memory.check_file_sizes();
        self.files_checked = Instant::now();
        if let Err(error) = result {
            self.end(StopReason::Failed, Some(error.into()));
        }
    }

    /// Returns the memory of a running guest, if it contains files.
    fn memory_to_check(&self) -> Option<&GuestMemory> {
        match &self.phase {
            Phase::Running(machine) => {
                Some(machine.memory()).filter(|memory| memory.has_files_to_check())
            }
            _ => None,
        }
    }
}
