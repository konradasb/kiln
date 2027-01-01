//! The usage of one rate.

use std::num::NonZeroU64;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::Rate;
use crate::synchronization::AtomicU64;

/// The nanoseconds in a second.
const NANOSECONDS: u64 = 1_000_000_000;

/// The duration of a burst at the rate, in nanoseconds, if the rate does not specify one.
const DEFAULT_BURST: u64 = NANOSECONDS / 10;

/// The minimum duration of a burst, in nanoseconds. It compensates for late wake-ups of a thread.
const MIN_BURST: u64 = NANOSECONDS / 200;

/// The usage of one rate, stored as the time up to which it is paid for.
///
/// All fields are atomic, so queues on different threads share a budget without a lock.
#[derive(Debug)]
pub(crate) struct Budget {
    /// The amount per second, or zero if it is unlimited.
    per_second: AtomicU64,
    /// The origin of the times below.
    epoch: Instant,
    /// The time up to which all usage is paid for, in nanoseconds.
    paid_until: AtomicU64,
    /// The time before that at which the next operation may begin, in nanoseconds.
    burst: AtomicU64,
}

impl Budget {
    /// Returns an unused budget, which is unlimited without a rate.
    pub(crate) fn new(rate: Option<Rate>) -> Self {
        let budget = Self {
            per_second: AtomicU64::new(0),
            epoch: Instant::now(),
            paid_until: AtomicU64::new(0),
            burst: AtomicU64::new(0),
        };
        budget.change(rate);
        budget
    }

    /// Replaces the rate and forgets the usage. That usage was charged at the old rate, and could
    /// take years to pay for if the rate was very low.
    pub(crate) fn change(&self, rate: Option<Rate>) {
        let per_second = rate.map_or(0, |rate| rate.per_second.get());
        let burst = rate.and_then(|rate| Some(time_for(rate.burst?, rate.per_second)));
        let burst = burst.unwrap_or(DEFAULT_BURST).max(MIN_BURST);
        self.burst.store(burst, Ordering::Relaxed);
        self.per_second.store(per_second, Ordering::Relaxed);
        // A thread that observes this store also observes the new rate.
        self.paid_until.store(0, Ordering::Release);
    }

    /// Whether there is a rate.
    pub(crate) fn is_limited(&self) -> bool {
        self.per_second.load(Ordering::Relaxed) != 0
    }

    /// Returns the time at which the next operation may begin, or `None` if it may begin now.
    pub(crate) fn paused_until(&self, now: Instant) -> Option<Instant> {
        let start = self.paid_until.load(Ordering::Relaxed);
        let start = start.saturating_sub(self.burst.load(Ordering::Relaxed));
        if start <= self.since_epoch(now) {
            return None;
        }
        // An overflow means a pause of many years. The caller then checks again after an hour.
        let time = self.epoch.checked_add(Duration::from_nanos(start));
        time.or_else(|| now.checked_add(Duration::from_hours(1)))
    }

    /// Charges this amount.
    pub(crate) fn spend(&self, amount: u64, now: Instant) {
        let per_second = self.per_second.load(Ordering::Relaxed);
        let Some(rate) = NonZeroU64::new(per_second) else {
            return;
        };
        let (now, cost) = (self.since_epoch(now), time_for(amount, rate));
        let next = |paid: u64| paid.max(now).saturating_add(cost);
        self.paid_until
            .update(Ordering::AcqRel, Ordering::Relaxed, next);
        // If the rate changed in between, the cost was computed at the old rate and may have been
        // added after `change` cleared the usage.
        if self.per_second.load(Ordering::Relaxed) != per_second {
            // Another thread can add its usage to this zero instead of that of `change`, and must
            // then observe the new rate too.
            self.paid_until.store(0, Ordering::Release);
        }
    }

    /// Returns the nanoseconds since the epoch, which overflow after 584 years.
    fn since_epoch(&self, now: Instant) -> u64 {
        let elapsed = now.saturating_duration_since(self.epoch);
        u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX)
    }
}

/// Returns the duration of an amount at a rate in nanoseconds, rounded up.
fn time_for(amount: u64, per_second: NonZeroU64) -> u64 {
    let time = u128::from(amount).saturating_mul(NANOSECONDS.into());
    u64::try_from(time.div_ceil(per_second.get().into())).unwrap_or(u64::MAX)
}

#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn budget(per_second: u64, burst: u64) -> Budget {
        Budget::new(Some(rate(per_second, burst)))
    }

    fn rate(per_second: u64, burst: u64) -> Rate {
        Rate {
            per_second: per_second.try_into().unwrap(),
            burst: Some(burst),
        }
    }

    /// Performs as many operations of this size as the budget allows in this time. Each pause ends
    /// late by `delay`. Returns the total amount.
    fn spend_for(budget: &Budget, time: Duration, size: u64, delay: Duration) -> u64 {
        let (start, mut now, mut total) = (budget.epoch, budget.epoch, 0);
        while now.saturating_duration_since(start) < time {
            if let Some(next) = budget.paused_until(now) {
                now = next + delay;
            } else {
                budget.spend(size, now);
                total += size;
            }
        }
        total
    }

    #[test]
    fn a_burst_may_come_at_once_and_the_rest_at_the_rate() {
        let budget = budget(1000, 50);
        let start = budget.epoch;
        for _ in 0..=50 {
            assert_eq!(budget.paused_until(start), None);
            budget.spend(1, start);
        }
        let next = start + Duration::from_millis(1);
        assert_eq!(budget.paused_until(start), Some(next));
        assert_eq!(budget.paused_until(next), None);
        // An idle period restores no more than the burst.
        let later = start + Duration::from_secs(60);
        for _ in 0..=50 {
            assert_eq!(budget.paused_until(later), None);
            budget.spend(1, later);
        }
        assert!(budget.paused_until(later).is_some());
    }

    #[test]
    fn what_is_larger_than_the_burst_is_paid_for_afterwards() {
        let budget = budget(1000, 10);
        budget.spend(5000, budget.epoch);
        let next = budget.epoch + Duration::from_millis(4990);
        assert_eq!(budget.paused_until(budget.epoch), Some(next));
    }

    #[test]
    fn a_debt_of_less_than_a_millisecond_ends() {
        let budget = budget(3_000_000, 6_000_000);
        budget.spend(6_000_001, budget.epoch);
        // A third of a microsecond, rounded up.
        let next = budget.epoch + Duration::from_nanos(334);
        assert_eq!(budget.paused_until(budget.epoch), Some(next));
        assert_eq!(budget.paused_until(next), None);
    }

    #[test]
    fn a_new_rate_forgets_what_is_spent() {
        let budget = budget(1, 0);
        let start = budget.epoch;
        budget.spend(1_000_000, start);
        budget.change(Some(rate(1000, 0)));
        assert_eq!(budget.paused_until(start), None);
        budget.spend(1000, start);
        let next = start + Duration::from_millis(995);
        assert_eq!(budget.paused_until(start), Some(next));
        budget.change(None);
        budget.spend(u64::MAX, start);
        assert_eq!(budget.paused_until(start), None);
    }

    #[test]
    fn no_amount_is_too_large() {
        let budget = budget(1, 0);
        budget.spend(u64::MAX, budget.epoch);
        budget.spend(u64::MAX, budget.epoch);
        assert!(budget.paused_until(budget.epoch).is_some());
    }

    proptest! {
        #[test]
        fn consumption_never_exceeds_the_rate_and_the_burst(
            per_second in 100_u64..1 << 32,
            burst_ms in 0_u64..500,
            size in 1_u64..1 << 20,
            delay_us in 0_u64..4000,
        ) {
            let burst = per_second * burst_ms / 1000;
            let budget = budget(per_second, burst);
            // This limits the test to some thousand operations.
            let size = size.max(per_second / 4000);
            let delay = Duration::from_micros(delay_us);
            let total = spend_for(&budget, Duration::from_secs(4), size, delay);
            let most = 4 * per_second + burst.max(per_second / 200) + 2 * size;
            prop_assert!(total <= most, "{total} of {most}");
            // Late wake-ups do not reduce the total: the minimum burst compensates for them.
            prop_assert!(total + total / 50 + 2 * size >= 4 * per_second, "{total}");
        }
    }
}
