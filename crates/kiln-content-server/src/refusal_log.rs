//! The rate limit for log messages about refused connections.
//!
//! A VM process can open connections beyond its limit in a loop. With a message for each of them,
//! it could fill the log of the server. The first refusal is therefore logged at once, and those
//! that follow only as a number, once in each interval.

use std::mem;
use std::num::NonZeroU64;
use std::time::{Duration, Instant};

/// The minimum time between two messages.
const INTERVAL: Duration = Duration::from_mins(1);

/// The refusals that are not in the log yet.
#[derive(Debug, Default)]
pub(crate) struct RefusalLog {
    /// The end of the current interval, if there was a message in it.
    interval_end: Option<Instant>,
    /// The number of refusals since the last message.
    omitted: u64,
}

impl RefusalLog {
    /// Counts a refused connection, and returns whether to log it now.
    pub(crate) fn admit(&mut self, now: Instant) -> bool {
        if self.interval_end.is_some() {
            self.omitted = self.omitted.saturating_add(1);
            return false;
        }
        self.interval_end = now.checked_add(INTERVAL);
        true
    }

    /// Returns the time of the next call of [`Self::take_due`], if one is necessary.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.interval_end
    }

    /// Returns the number of omitted refusals to log, if the interval is over and there are any.
    /// This message starts another interval.
    pub(crate) fn take_due(&mut self, now: Instant) -> Option<NonZeroU64> {
        self.interval_end.take_if(|end| *end <= now)?;
        let omitted = self.take_all()?;
        self.interval_end = now.checked_add(INTERVAL);
        Some(omitted)
    }

    /// Returns the number of omitted refusals, if there are any, without regard to the interval.
    pub(crate) fn take_all(&mut self) -> Option<NonZeroU64> {
        NonZeroU64::new(mem::take(&mut self.omitted))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_of_refusals_writes_one_message_per_interval() {
        let mut log = RefusalLog::default();
        let start = Instant::now();
        assert_eq!(log.deadline(), None);
        assert!(log.admit(start));
        assert_eq!(log.deadline(), Some(start + INTERVAL));
        for _ in 0..1000 {
            assert!(!log.admit(start));
            assert_eq!(log.take_due(start + INTERVAL / 2), None);
        }
        assert_eq!(log.take_due(start + INTERVAL), NonZeroU64::new(1000));
        assert!(!log.admit(start + INTERVAL));
        assert_eq!(log.take_due(start + INTERVAL * 2), NonZeroU64::new(1));

        // Without a refusal in an interval, the next one is logged at once.
        assert_eq!(log.take_due(start + INTERVAL * 3), None);
        assert_eq!(log.deadline(), None);
        assert!(log.admit(start + INTERVAL * 3));
    }

    #[test]
    fn the_end_of_the_server_does_not_wait_for_the_interval() {
        let mut log = RefusalLog::default();
        let now = Instant::now();
        assert!(log.admit(now));
        assert_eq!(log.take_all(), None);
        assert!(!log.admit(now));
        assert_eq!(log.take_all(), NonZeroU64::new(1));
        assert_eq!(log.take_all(), None);
    }
}
