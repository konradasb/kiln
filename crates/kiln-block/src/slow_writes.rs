//! The reaction to writes that wait for the storage.
//!
//! A write to the page cache normally only copies the data. It waits for the storage if the host has
//! too many modified pages, or during a commit of the file system. The worker then cannot process
//! other requests to the disk. After such a write, the kernel therefore receives the writes for a
//! while, and its threads wait in place of the worker.

use std::time::{Duration, Instant};

/// The duration from which a write counts as slow. The copy of the largest write takes far less.
/// The host delays a process with too many modified pages by at least 10 ms.
const SLOW: Duration = Duration::from_millis(5);

/// The time until the worker executes a write again, as a multiple of the time that the slow write
/// has taken. The worker therefore waits for at most a tenth of the time.
const PAUSE_FACTOR: u32 = 10;

/// Decides whether the worker may execute writes that can wait for the storage.
#[derive(Debug, Default)]
pub(crate) struct SlowWrites {
    /// The end of the time in which the kernel receives all writes.
    paused_until: Option<Instant>,
}

impl SlowWrites {
    /// Records the time that the worker has taken for a write. Returns whether the write was slow.
    pub(crate) fn record(&mut self, started: Instant, now: Instant) -> bool {
        let taken = now.saturating_duration_since(started);
        let is_slow = taken >= SLOW;
        if is_slow {
            self.paused_until = now.checked_add(taken.saturating_mul(PAUSE_FACTOR));
        }
        is_slow
    }

    /// Returns whether the kernel receives all writes now.
    pub(crate) fn are_expected(&mut self) -> bool {
        self.are_expected_at(Instant::now)
    }

    /// Returns whether the kernel receives all writes at the time that `now` returns.
    fn are_expected_at(&mut self, now: impl FnOnce() -> Instant) -> bool {
        // Most disks never have a slow write, and need no clock.
        let Some(end) = self.paused_until else {
            return false;
        };
        if now() < end {
            return true;
        }
        self.paused_until = None;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_write_pauses_the_worker() {
        let mut writes = SlowWrites::default();
        let start = Instant::now();
        let after = |duration| start + duration;
        assert!(!writes.record(start, after(SLOW / 2)));
        assert!(!writes.are_expected_at(|| after(SLOW)));
        assert!(writes.record(start, after(SLOW)));
        assert!(writes.are_expected_at(|| after(SLOW * PAUSE_FACTOR)));
        assert!(!writes.are_expected_at(|| after(SLOW * (PAUSE_FACTOR + 1))));
        // The time is no longer needed.
        assert!(!writes.are_expected_at(|| unreachable!()));
    }
}
