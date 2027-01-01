//! The rate limit for messages of the same place in the code.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use log::{Level, Record};

use super::entry::truncated;

/// The maximum number of messages in a burst.
const MESSAGES_AT_ONCE: u32 = 10;

/// The interval after which another message is permitted, and after which the number of suppressed
/// messages is reported.
const INTERVAL: Duration = Duration::from_mins(1);

/// The number of messages after which [`LONG_INTERVAL`] applies. A VM can run for months, and its
/// log is often in the memory of the host.
const MESSAGES_BEFORE_LONG_INTERVAL: u32 = 1000;

/// The interval for a place that has logged many messages since the start of the process.
const LONG_INTERVAL: Duration = Duration::from_hours(1);

/// The maximum length of the example of a suppressed message, in bytes.
const MAX_EXAMPLE_LENGTH: usize = 256;

/// A place in the code that logs messages. Their number is limited by the size of the program, so a
/// guest cannot fill the memory with them.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct CallSite {
    /// The source file.
    file: &'static str,
    /// The line.
    line: u32,
}

impl CallSite {
    /// Returns the origin of a message.
    pub(super) fn of(record: &Record<'_>) -> Self {
        Self {
            // Messages without a file share a limit. The macros always set the file.
            file: record.file_static().unwrap_or_default(),
            line: record.line().unwrap_or_default(),
        }
    }
}

/// Messages from the same place that were not printed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Suppressed {
    /// The number.
    pub(super) count: u64,
    /// The first message, which may be truncated.
    pub(super) example: String,
    /// The level.
    pub(super) level: Level,
    /// The target.
    pub(super) target: String,
}

/// The rate limits of all places.
#[derive(Debug)]
pub(super) struct CallSites(BTreeMap<CallSite, Allowance>);

/// The rate limit of a place.
#[derive(Debug)]
struct Allowance {
    /// The number of messages that are permitted now.
    count: u32,
    /// The number of messages that were printed since the start of the process.
    printed: u32,
    /// The time of the last increase of `count`.
    since: Instant,
    /// The messages that were suppressed, and the time of the first one.
    suppressed: Option<(Instant, Suppressed)>,
}

impl CallSites {
    /// Returns the limits before the first message.
    pub(super) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Counts a message, and returns whether it may be printed.
    pub(super) fn admit(&mut self, site: &CallSite, record: &Record<'_>, now: Instant) -> bool {
        let allowance = self.0.entry(*site).or_insert_with(|| Allowance {
            count: MESSAGES_AT_ONCE,
            printed: 0,
            since: now,
            suppressed: None,
        });
        if allowance.admit(now) {
            return true;
        }
        let (_, suppressed) = allowance.suppressed.get_or_insert_with(|| {
            let suppressed = Suppressed {
                count: 0,
                example: truncated(*record.args(), MAX_EXAMPLE_LENGTH),
                level: record.level(),
                target: record.target().to_owned(),
            };
            (now, suppressed)
        });
        suppressed.count = suppressed.count.saturating_add(1);
        false
    }

    /// Returns the suppressed messages of all places that suppress messages for at least the
    /// interval. The next call does not return them again.
    pub(super) fn take_due(&mut self, now: Instant) -> Vec<Suppressed> {
        self.take_if(|since, interval| now.saturating_duration_since(since) >= interval)
    }

    /// Returns all suppressed messages. The next call does not return them again.
    pub(super) fn take_all(&mut self) -> Vec<Suppressed> {
        self.take_if(|_, _| true)
    }

    /// Returns the suppressed messages of each place that has started to suppress them at a
    /// suitable time. The arguments of `is_due` are this time and the interval of the place.
    fn take_if(&mut self, is_due: impl Fn(Instant, Duration) -> bool) -> Vec<Suppressed> {
        let allowances = self.0.values_mut();
        let due = allowances.filter_map(|allowance| {
            let interval = allowance.interval();
            let is_due = |(since, _): &mut (Instant, _)| is_due(*since, interval);
            let suppressed = allowance.suppressed.take_if(is_due);
            suppressed.map(|(_, suppressed)| suppressed)
        });
        due.collect()
    }
}

impl Allowance {
    /// Returns whether a message may be printed.
    fn admit(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.since);
        let earned = elapsed.as_secs() / self.interval().as_secs();
        if earned > 0 {
            let earned = u32::try_from(earned).unwrap_or(u32::MAX);
            self.count = self.count.saturating_add(earned).min(MESSAGES_AT_ONCE);
            self.since = now;
        }
        let is_admitted = self.count > 0;
        self.count = self.count.saturating_sub(1);
        self.printed = self.printed.saturating_add(is_admitted.into());
        is_admitted
    }

    /// Returns the interval after which another message is permitted.
    fn interval(&self) -> Duration {
        if self.printed < MESSAGES_BEFORE_LONG_INTERVAL {
            INTERVAL
        } else {
            LONG_INTERVAL
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Logs this many messages from a line, and returns how many are admitted.
    fn admitted(sites: &mut CallSites, line: u32, now: Instant, count: usize) -> usize {
        let site = CallSite {
            file: "queue.rs",
            line,
        };
        let results = (0..count).map(|number| {
            sites.admit(
                &site,
                &Record::builder()
                    .level(Level::Warn)
                    .target("kiln_net")
                    .args(format_args!("bad queue {number}"))
                    .build(),
                now,
            )
        });
        results.filter(|is_admitted| *is_admitted).count()
    }

    #[test]
    fn each_place_has_its_own_limit() {
        let start = Instant::now();
        let sites = &mut CallSites::new();
        assert_eq!(admitted(sites, 1, start, 1000), 10);
        assert_eq!(admitted(sites, 2, start, 5), 5);
        assert_eq!(admitted(sites, 1, start + INTERVAL / 2, 100), 0);
        assert_eq!(admitted(sites, 1, start + INTERVAL, 5), 1);
        // After a day without messages, the burst is as large as at the start.
        assert_eq!(admitted(sites, 1, start + INTERVAL * 1440, 1000), 10);
    }

    #[test]
    fn a_year_of_messages_fills_no_disk() {
        let start = Instant::now();
        let sites = &mut CallSites::new();
        let mut lines = 0;
        for minute in 0..365 * 1440 {
            let now = start + Duration::from_mins(minute);
            lines += sites.take_due(now).len() + admitted(sites, 1, now, 20);
        }
        // Without the second interval, there would be a million.
        assert!((10_000..25_000).contains(&lines), "{lines}");
    }

    #[test]
    fn suppressed_messages_are_reported_once() {
        let start = Instant::now();
        let sites = &mut CallSites::new();
        admitted(sites, 1, start, 47);
        assert_eq!(sites.take_due(start + INTERVAL / 2), []);
        let expected = Suppressed {
            count: 37,
            example: "bad queue 10".to_owned(),
            level: Level::Warn,
            target: "kiln_net".to_owned(),
        };
        assert_eq!(sites.take_due(start + INTERVAL), [expected]);
        assert_eq!(sites.take_due(start + INTERVAL * 2), []);
        admitted(sites, 1, start, 1);
        // The end of the process does not wait for the interval.
        assert_eq!(sites.take_all().len(), 1);
        assert_eq!(sites.take_all(), []);
    }
}
