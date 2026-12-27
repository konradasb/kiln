//! The decision whether a device publishes completed requests at once, or several of them together.
//!
//! An interrupt for each request takes a large part of the guest's CPU time if the device is faster
//! than the driver. A driver with many requests in flight needs no interrupt for each of them,
//! because it has other work: it prepares the next requests. A driver that waits for its last
//! request needs the interrupt at once.
//!
//! The device cannot see how many requests the driver keeps in flight, and finds out by trial. It
//! holds completed requests until their number reaches a target, which rises after successful
//! batches. If no further request completes for a moment, the batch has stalled, and the device
//! publishes it. A driver that waits for its requests stalls every batch, so the target falls after
//! two successive stalls. A single stall has other causes, such as a timer interrupt in the guest.
//!
//! The device polls its queue while it holds a batch, because this is the fastest way to complete
//! it. If the vCPU shares the CPU of the device, however, the driver can send no request during the
//! poll, and every batch stalls. The device therefore also tries to sleep while it holds a batch.
//! It uses this method only where polling fails, because a driver with its own CPU would often wait
//! for the end of the sleep.

use std::time::{Duration, Instant};

/// The maximum target. More requests for each interrupt save little more time.
///
/// The driver waits for every batch if the target equals its queue depth, and no batch stalls. A
/// higher target reveals this, but there is none above the maximum, so the maximum is not a usual
/// queue depth.
const MAX_TARGET: u16 = 15;

/// The target of the first trial. For the same reason, it is higher than 2: a queue depth of 2
/// gains nothing from batches.
const FIRST_TARGET: u16 = 4;

/// The time without a further completed request after which a batch has stalled.
const STALL: Duration = Duration::from_micros(30);

/// The duration of a sleep, and the time without a further completed request after which a batch
/// has stalled that the device holds asleep. A shorter sleep leaves the driver too little time for
/// a large batch.
const SLEEP: Duration = Duration::from_micros(50);

/// The number of batches that the device holds asleep before it polls for one. This detects that
/// the driver has a CPU of its own again.
const BATCHES_BEFORE_POLL: u16 = 64;

/// The maximum number of failed attempts to poll before the device tries to sleep, after many sleeps
/// that failed. Every such trial delays several requests by [`SLEEP`].
const MAX_POLLS_BEFORE_SLEEP: u16 = 16;

/// The number of successive stalls after which the target falls.
const STALLS_BEFORE_FALL: u16 = 2;

/// The maximum delay of a completed request.
const MAX_DELAY: Duration = Duration::from_micros(100);

/// The number of requests that are published at once before the device tries to hold one. A failed
/// trial delays two requests by [`STALL`].
const REQUESTS_BEFORE_TRIAL: u16 = 2048;

/// The number of complete batches before the target rises.
const BATCHES_BEFORE_RISE: u16 = 64;

/// What a device does with its completed requests.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Hold {
    /// The device publishes them.
    Publish,
    /// The device holds them, and looks for further requests at once.
    Poll,
    /// The device holds them, and sleeps until this time.
    Sleep(Instant),
}

/// How the device waits for further requests while it holds a batch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Method {
    /// The device polls the queue.
    Polling,
    /// The device sleeps, because polling failed. The number of batches since then, or since the
    /// last attempt to poll, is limited by [`BATCHES_BEFORE_POLL`].
    Sleeping(u16),
}

/// Decides when the device of a queue publishes completed requests.
#[derive(Clone, Debug)]
pub struct Coalescing {
    /// The number of requests that the device publishes together.
    target: u16,
    /// The number of successive batches that have reached the target.
    complete_batches: u16,
    /// The number of successive batches that have stalled.
    stalled_batches: u16,
    /// How the device waits for further requests.
    method: Method,
    /// The number of attempts to poll that have failed since the last sleep.
    failed_polls: u16,
    /// The number of such attempts before the device tries to sleep. It doubles after each failure
    /// to sleep.
    polls_before_sleep: u16,
    /// The batch that the device holds.
    held: Option<Batch>,
}

/// Completed requests that are not published yet.
#[derive(Clone, Copy, Debug)]
struct Batch {
    /// The number of requests.
    size: u16,
    /// The time at which the device began to hold them.
    start: Instant,
    /// The time of the last change of the size.
    last_change: Instant,
}

impl Default for Coalescing {
    fn default() -> Self {
        Self {
            target: 1,
            complete_batches: 0,
            stalled_batches: 0,
            method: Method::Polling,
            failed_polls: 0,
            polls_before_sleep: 1,
            held: None,
        }
    }
}

impl Coalescing {
    /// Decides about the completed requests of the device, whose number is `size`. While the device
    /// holds any, it must call this method again after each poll or sleep.
    pub fn hold(&mut self, size: u16, now: Instant) -> Hold {
        if size == 0 {
            return Hold::Publish;
        }
        let held = self.held.take();
        if size >= self.target {
            self.count_complete_batch(held.is_some());
            return Hold::Publish;
        }
        let mut batch = held.unwrap_or(Batch {
            size,
            start: now,
            last_change: now,
        });
        if size != batch.size {
            batch.size = size;
            batch.last_change = now;
        }
        let polls = self.polls();
        let patience = if polls { STALL } else { SLEEP };
        if now.saturating_duration_since(batch.last_change) >= patience {
            self.count_stalled_batch(size);
            return Hold::Publish;
        }
        let time_left = MAX_DELAY.saturating_sub(now.saturating_duration_since(batch.start));
        if time_left.is_zero() {
            self.count_batch();
            return Hold::Publish;
        }
        self.held = Some(batch);
        if polls {
            return Hold::Poll;
        }
        let unchanged = now.saturating_duration_since(batch.last_change);
        let sleep = patience.saturating_sub(unchanged).min(time_left);
        now.checked_add(sleep).map_or(Hold::Poll, Hold::Sleep)
    }

    /// Ends the current batch, because the device publishes its requests for another reason.
    pub fn end_batch(&mut self) {
        self.held = None;
    }

    /// Returns whether the device polls while it holds the current batch.
    fn polls(&self) -> bool {
        match self.method {
            Method::Polling => true,
            Method::Sleeping(batches) => batches >= BATCHES_BEFORE_POLL,
        }
    }

    /// Records the end of a batch, for the next attempt to poll.
    fn count_batch(&mut self) {
        if let Method::Sleeping(batches) = self.method {
            let is_attempt = batches >= BATCHES_BEFORE_POLL;
            let batches = if is_attempt {
                0
            } else {
                batches.saturating_add(1)
            };
            self.method = Method::Sleeping(batches);
        }
    }

    /// Records a batch that has reached the target, and raises the target after enough of them. If
    /// the device held it, the method was successful.
    fn count_complete_batch(&mut self, was_held: bool) {
        if was_held && self.polls() {
            self.method = Method::Polling;
        } else if was_held {
            self.polls_before_sleep = 1;
            self.count_batch();
        }
        self.stalled_batches = 0;
        self.complete_batches = self.complete_batches.saturating_add(1);
        let needed = if self.target == 1 {
            REQUESTS_BEFORE_TRIAL
        } else {
            BATCHES_BEFORE_RISE
        };
        if self.complete_batches >= needed {
            let next = self.target.saturating_mul(2);
            self.target = next.clamp(FIRST_TARGET, MAX_TARGET);
            self.complete_batches = 0;
        }
    }

    /// Records a batch that has stalled at this size, and lowers the target if the previous one
    /// stalled too. If no batch remains, the device tries the other method.
    fn count_stalled_batch(&mut self, size: u16) {
        let is_attempt = self.method != Method::Polling && self.polls();
        self.count_batch();
        if is_attempt {
            // The stall says nothing about batches that the device holds asleep.
            return;
        }
        self.stalled_batches = self.stalled_batches.saturating_add(1);
        if self.stalled_batches < STALLS_BEFORE_FALL {
            return;
        }
        self.target = size.saturating_sub(1).max(1);
        self.complete_batches = 0;
        self.stalled_batches = 0;
        if self.target == 1 {
            self.change_method();
        }
    }

    /// Tries the other method, because the current one completes no batch.
    fn change_method(&mut self) {
        if self.method != Method::Polling {
            self.method = Method::Polling;
            let doubled = self.polls_before_sleep.saturating_mul(2);
            self.polls_before_sleep = doubled.min(MAX_POLLS_BEFORE_SLEEP);
            return;
        }
        self.failed_polls = self.failed_polls.saturating_add(1);
        if self.failed_polls >= self.polls_before_sleep {
            self.failed_polls = 0;
            self.method = Method::Sleeping(0);
            self.target = FIRST_TARGET;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The time in which the driver of the tests sends a request.
    const REQUEST: Duration = Duration::from_micros(7);

    /// The interval at which the device of the tests checks its queue.
    const TURN: Duration = Duration::from_micros(1);

    /// The number of requests that the driver of the tests sends.
    const COUNT: u32 = 100_000;

    /// The result of a simulation.
    #[derive(Debug, Default)]
    struct Outcome {
        /// The number of interrupts.
        interrupts: u32,
        /// The time in which the driver could not send a request.
        waiting: Duration,
        /// The maximum time for which the device held a batch.
        max_delay: Duration,
    }

    /// The CPU of the driver.
    #[derive(Clone, Copy, Eq, PartialEq)]
    enum DriverCpu {
        /// The driver has a CPU of its own.
        Own,
        /// The device uses the same CPU, so the driver stands still while the device polls.
        Shared,
    }

    /// Simulates a driver with its own CPU.
    fn simulate(queue_depth: u16, pause_interval: u32) -> Outcome {
        let mut coalescing = Coalescing::default();
        simulate_with(&mut coalescing, DriverCpu::Own, queue_depth, pause_interval)
    }

    /// Simulates a driver with this maximum number of requests in flight. The device completes each
    /// request at once, unless it sleeps. The driver makes a pause before every request whose
    /// number is a multiple of `pause_interval`.
    fn simulate_with(
        coalescing: &mut Coalescing,
        driver_cpu: DriverCpu,
        queue_depth: u16,
        pause_interval: u32,
    ) -> Outcome {
        let mut outcome = Outcome::default();
        let mut now = Instant::now();
        let mut next_request = now + REQUEST;
        let (mut sent, mut unpublished, mut held_since) = (0, 0, now);
        let mut hold = Hold::Publish;
        while sent < COUNT {
            now += TURN;
            if driver_cpu == DriverCpu::Shared && hold == Hold::Poll {
                next_request += TURN;
            }
            if unpublished == queue_depth {
                outcome.waiting += TURN;
                next_request = now + REQUEST;
            } else if now >= next_request {
                if unpublished == 0 {
                    held_since = now;
                }
                sent += 1;
                unpublished += 1;
                let has_pause = sent % pause_interval == 0;
                let pause = if has_pause { STALL * 2 } else { Duration::ZERO };
                next_request = now + REQUEST + pause;
            }
            if unpublished == 0 || matches!(hold, Hold::Sleep(end) if now < end) {
                continue;
            }
            hold = coalescing.hold(unpublished, now);
            if hold == Hold::Publish {
                outcome.interrupts += 1;
                outcome.max_delay = outcome.max_delay.max(now - held_since);
                unpublished = 0;
            }
        }
        outcome
    }

    #[test]
    fn a_driver_with_one_request_in_flight_rarely_waits() {
        let outcome = simulate(1, COUNT);
        assert!(outcome.waiting * 50 < REQUEST * COUNT, "{outcome:?}");
    }

    #[test]
    fn a_driver_rarely_waits_at_usual_queue_depths() {
        for queue_depth in [2, 4, 8, 16, 32] {
            let outcome = simulate(queue_depth, COUNT);
            assert!(
                outcome.waiting * 20 < REQUEST * COUNT,
                "{queue_depth}: {outcome:?}"
            );
        }
    }

    #[test]
    fn many_requests_in_flight_share_interrupts() {
        for pause_interval in [COUNT, 100] {
            let outcome = simulate(32, pause_interval);
            assert!(outcome.interrupts * 8 < COUNT, "{outcome:?}");
            assert_eq!(outcome.waiting, Duration::ZERO);
        }
    }

    #[test]
    fn few_requests_in_flight_share_interrupts() {
        let outcome = simulate(4, COUNT);
        assert!(outcome.interrupts * 2 < COUNT, "{outcome:?}");
    }

    #[test]
    fn many_requests_in_flight_share_interrupts_on_a_shared_cpu() {
        let mut coalescing = Coalescing::default();
        for pause_interval in [COUNT, 100] {
            let outcome = simulate_with(&mut coalescing, DriverCpu::Shared, 32, pause_interval);
            assert!(outcome.interrupts * 6 < COUNT, "{outcome:?}");
        }
    }

    #[test]
    fn one_request_in_flight_rarely_waits_on_a_shared_cpu() {
        let mut coalescing = Coalescing::default();
        let outcome = simulate_with(&mut coalescing, DriverCpu::Shared, 1, COUNT);
        assert!(outcome.waiting * 50 < REQUEST * COUNT, "{outcome:?}");
    }

    #[test]
    fn a_device_polls_again_once_the_driver_has_its_own_cpu() {
        let mut coalescing = Coalescing::default();
        simulate_with(&mut coalescing, DriverCpu::Shared, 8, COUNT);
        assert_ne!(coalescing.method, Method::Polling);
        let outcome = simulate_with(&mut coalescing, DriverCpu::Own, 8, COUNT);
        assert_eq!(coalescing.method, Method::Polling);
        assert!(outcome.waiting * 20 < REQUEST * COUNT, "{outcome:?}");
    }

    #[test]
    fn the_delay_is_limited() {
        for driver_cpu in [DriverCpu::Own, DriverCpu::Shared] {
            for queue_depth in 1..=40 {
                let mut coalescing = Coalescing::default();
                let outcome = simulate_with(&mut coalescing, driver_cpu, queue_depth, 100);
                assert!(outcome.max_delay <= MAX_DELAY, "{outcome:?}");
            }
        }
    }
}
