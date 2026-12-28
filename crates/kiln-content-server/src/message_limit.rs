//! The rate limit for the log messages about one kind of failure.
//!
//! A VM process can cause the same failure in a loop, for example with connections that begin with
//! an invalid message. With a log message for each of them, it could fill the log of the server.
//! The first message is therefore logged at once. Of those that follow, only the last one is
//! logged, with their number, once in each interval.

use std::fmt::{self, Display, Formatter};
use std::mem;
use std::num::NonZeroU64;
use std::time::{Duration, Instant};

/// The minimum time between two messages.
const INTERVAL: Duration = Duration::from_mins(1);

/// The messages that are not in the log yet.
#[derive(Debug, Default)]
pub(crate) struct MessageLimit {
    /// The end of the current interval, if there was a message in it.
    interval_end: Option<Instant>,
    /// The number of omitted messages since the last logged one.
    omitted: u64,
    /// The last omitted message.
    last: String,
}

/// The messages that were omitted in an interval.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Omitted {
    /// The last message.
    last: String,
    /// The number of messages, including the last one.
    count: NonZeroU64,
}

impl MessageLimit {
    /// Returns the message if it is to be logged now. Otherwise, counts it.
    pub(crate) fn admit(&mut self, message: String, now: Instant) -> Option<String> {
        if self.interval_end.is_some() {
            self.omitted = self.omitted.saturating_add(1);
            self.last = message;
            return None;
        }
        self.interval_end = now.checked_add(INTERVAL);
        Some(message)
    }

    /// Returns the time of the next call of [`Self::take_due`], if one is necessary.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.interval_end
    }

    /// Returns the omitted messages, if the interval is over and there are any. Their log message
    /// starts another interval.
    pub(crate) fn take_due(&mut self, now: Instant) -> Option<Omitted> {
        self.interval_end.take_if(|end| *end <= now)?;
        let omitted = self.take_all()?;
        self.interval_end = now.checked_add(INTERVAL);
        Some(omitted)
    }

    /// Returns the omitted messages, if there are any, without regard to the interval.
    pub(crate) fn take_all(&mut self) -> Option<Omitted> {
        let count = NonZeroU64::new(mem::take(&mut self.omitted))?;
        let last = mem::take(&mut self.last);
        Some(Omitted { last, count })
    }
}

impl Display for Omitted {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let Self { last, count } = self;
        write!(formatter, "{last} ({count} similar messages omitted)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the text for the log.
    fn text(omitted: Option<Omitted>) -> Option<String> {
        omitted.map(|omitted| omitted.to_string())
    }

    #[test]
    fn a_loop_of_failures_writes_one_message_per_interval() {
        let mut limit = MessageLimit::default();
        let start = Instant::now();
        assert_eq!(limit.deadline(), None);
        assert_eq!(limit.admit("first".into(), start), Some("first".into()));
        assert_eq!(limit.deadline(), Some(start + INTERVAL));
        for number in 1..=1000 {
            assert_eq!(limit.admit(format!("number {number}"), start), None);
            assert_eq!(limit.take_due(start + INTERVAL / 2), None);
        }
        assert_eq!(
            text(limit.take_due(start + INTERVAL)).unwrap(),
            "number 1000 (1000 similar messages omitted)"
        );
        assert_eq!(limit.admit("later".into(), start + INTERVAL), None);
        assert_eq!(
            text(limit.take_due(start + INTERVAL * 2)).unwrap(),
            "later (1 similar messages omitted)"
        );

        // Without a failure in an interval, the next one is logged at once.
        assert_eq!(limit.take_due(start + INTERVAL * 3), None);
        assert_eq!(limit.deadline(), None);
        assert!(limit.admit("next".into(), start + INTERVAL * 3).is_some());
    }

    #[test]
    fn the_end_of_the_server_does_not_wait_for_the_interval() {
        let mut limit = MessageLimit::default();
        let now = Instant::now();
        assert!(limit.admit("first".into(), now).is_some());
        assert_eq!(limit.take_all(), None);
        assert!(limit.admit("second".into(), now).is_none());
        assert_eq!(limit.take_all().unwrap().count, NonZeroU64::MIN);
        assert_eq!(limit.take_all(), None);
    }
}
