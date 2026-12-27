//! The time that a queue was paused by its limits.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The total time of all pauses. A device takes the lock only when it pauses, not for each
/// operation.
#[derive(Debug, Default)]
pub(crate) struct ThrottledTime(Mutex<Pauses>);

/// The pauses so far.
#[derive(Debug, Default)]
struct Pauses {
    /// The total time.
    total: Duration,
    /// The end of the last pause.
    end: Option<Instant>,
}

impl ThrottledTime {
    /// Adds a pause. A task may report the same pause several times, and only the time after the
    /// end of the last pause is added.
    pub(crate) fn add_pause(&self, now: Instant, end: Instant) {
        let mut pauses = self.pauses();
        let start = pauses.end.map_or(now, |counted| counted.max(now));
        let pause = end.saturating_duration_since(start);
        pauses.total = pauses.total.saturating_add(pause);
        pauses.end = Some(end.max(start));
    }

    /// Ends the current pause early, if there is one.
    pub(crate) fn end_pause(&self, now: Instant) {
        let mut pauses = self.pauses();
        let rest = pauses.end.map(|end| end.saturating_duration_since(now));
        pauses.total = pauses.total.saturating_sub(rest.unwrap_or_default());
        pauses.end = pauses.end.map(|end| end.min(now));
    }

    /// Returns the total time.
    pub(crate) fn total(&self) -> Duration {
        self.pauses().total
    }

    /// Locks the pauses. No thread panics while it holds the lock, so the state is always valid.
    fn pauses(&self) -> MutexGuard<'_, Pauses> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_moment_is_counted_twice() {
        let time = ThrottledTime::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        // The task checks again, and another queue has used some of the budget in between.
        time.add_pause(at(0), at(10));
        time.add_pause(at(4), at(10));
        time.add_pause(at(5), at(12));
        assert_eq!(time.total(), Duration::from_secs(12));
        // The queue was not paused in between.
        time.add_pause(at(20), at(21));
        assert_eq!(time.total(), Duration::from_secs(13));
        // The next pause may end earlier, if the limits have changed.
        time.add_pause(at(20), at(20));
        assert_eq!(time.total(), Duration::from_secs(13));
        // A change can also end a pause early.
        time.add_pause(at(30), at(40));
        time.end_pause(at(32));
        time.end_pause(at(33));
        assert_eq!(time.total(), Duration::from_secs(15));
        time.add_pause(at(32), at(33));
        assert_eq!(time.total(), Duration::from_secs(16));
    }
}
