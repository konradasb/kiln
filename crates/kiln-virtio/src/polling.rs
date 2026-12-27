//! The decision whether a device polls its queue before it waits for the driver.
//!
//! A device that waits needs a notification from the driver, which costs the guest an exit, and has
//! to be scheduled again, which takes longer than many requests. A driver that sends a request soon
//! after each response is served faster if the device watches the queue for a moment instead.
//!
//! A poll wastes CPU time if no request arrives in this moment. The past predicts this: the device
//! polls if recent requests arrived in time, and stops at the first failure. If polling has served
//! only a few requests until then, the number of prompt requests before the next attempt doubles.
//! This matters if the vCPU and the device share a CPU, because the driver then cannot send a
//! request while the device polls. A failure after many requests has no such consequence, because
//! timer interrupts of the guest cause one every few milliseconds.

use std::time::{Duration, Instant};

/// The duration of a poll, from the last request. It exceeds the time for a small request to a file
/// in memory and for the next request of the driver, about 20 µs on a slow processor.
const POLL: Duration = Duration::from_micros(50);

/// The maximum time between two requests of a driver that is worth polling for. If the device
/// waited in between, this time includes the notification and the wakeup.
const PROMPT: Duration = Duration::from_micros(100);

/// The minimum number of prompt requests before a poll.
const MIN_PROMPT: u32 = 4;

/// The number of requests without a failure that makes polling worthwhile. A failure takes [`POLL`],
/// and a success saves about 10 µs.
const WORTHWHILE: u32 = 16;

/// The maximum number of prompt requests before a poll, after many failures.
const MAX_PROMPT: u32 = 4096;

/// Decides whether the device of a queue polls or waits.
#[derive(Clone, Debug)]
pub struct AdaptivePolling {
    /// The time at which the device last found requests.
    last_request: Instant,
    /// Whether the device polls after requests.
    is_enabled: bool,
    /// The number of consecutive prompt requests while the device waited.
    prompt: u32,
    /// The number of requests that arrived in time since polling was enabled.
    served: u32,
    /// The number of prompt requests that enables polling.
    needed: u32,
}

impl AdaptivePolling {
    /// Returns the state of a new queue, whose device waits at first.
    #[must_use]
    pub fn new(now: Instant) -> Self {
        Self {
            last_request: now,
            is_enabled: false,
            prompt: 0,
            served: 0,
            needed: MIN_PROMPT,
        }
    }

    /// Records that the device has found requests in the queue.
    pub fn record_requests(&mut self, now: Instant) {
        let is_prompt = now.saturating_duration_since(self.last_request) <= PROMPT;
        self.last_request = now;
        if self.is_enabled {
            self.served = self.served.saturating_add(1);
        } else if is_prompt {
            self.prompt = self.prompt.saturating_add(1);
            self.is_enabled = self.prompt >= self.needed;
        } else {
            self.prompt = 0;
        }
    }

    /// Returns whether the device should look at the empty queue again instead of waiting.
    pub fn continues(&mut self, now: Instant) -> bool {
        if !self.is_enabled {
            return false;
        }
        if now.saturating_duration_since(self.last_request) < POLL {
            return true;
        }
        self.is_enabled = false;
        self.prompt = 0;
        self.needed = if self.served >= WORTHWHILE {
            MIN_PROMPT
        } else {
            self.needed.saturating_mul(2).min(MAX_PROMPT)
        };
        self.served = 0;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the time that a device polls for `count` requests with this interval.
    fn time_polled(polling: &mut AdaptivePolling, count: u32, interval: Duration) -> Duration {
        let mut now = Instant::now();
        polling.record_requests(now);
        let mut total = Duration::ZERO;
        for _ in 0..count {
            let next = now + interval;
            while now < next && polling.continues(now) {
                now += Duration::from_micros(1);
                total += Duration::from_micros(1);
            }
            now = next;
            polling.record_requests(now);
        }
        total
    }

    #[test]
    fn a_device_polls_while_requests_arrive_in_time() {
        let mut polling = AdaptivePolling::new(Instant::now());
        let interval = Duration::from_micros(20);
        let total = time_polled(&mut polling, 100, interval);
        assert!(total > interval * 90, "{total:?}");
        // The poll after the last request ends.
        let last = polling.last_request;
        assert!(polling.continues(last + POLL / 2));
        assert!(!polling.continues(last + POLL));
        assert!(!polling.continues(last + POLL));
    }

    #[test]
    fn a_device_does_not_poll_for_rare_requests() {
        let mut polling = AdaptivePolling::new(Instant::now());
        let total = time_polled(&mut polling, 100, Duration::from_micros(150));
        assert_eq!(total, Duration::ZERO);
    }

    #[test]
    fn a_device_polls_despite_occasional_failures() {
        let mut polling = AdaptivePolling::new(Instant::now());
        // Each poll fails, so attempts become rare.
        time_polled(&mut polling, 100_000, Duration::from_micros(60));
        let interval = Duration::from_micros(20);
        time_polled(&mut polling, MAX_PROMPT, interval);
        for _ in 0..100 {
            time_polled(&mut polling, 1, Duration::from_micros(60));
            let total = time_polled(&mut polling, 200, interval);
            assert!(total > interval * 180, "{total:?}");
        }
    }

    #[test]
    fn unsuccessful_polls_become_rare() {
        // Each request arrives soon after the end of a poll, as on a shared CPU.
        let mut polling = AdaptivePolling::new(Instant::now());
        let interval = Duration::from_micros(60);
        let total = time_polled(&mut polling, 100_000, interval);
        assert!(total * 500 < interval * 100_000, "{total:?}");
    }
}
