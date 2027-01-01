//! Rate limiter for the bandwidth and operations of a device.
//!
//! A limiter stores one number for each rate: the time up to which all usage is paid for. An
//! operation advances that time by its size divided by the rate. The next operation may begin once
//! that time is reached, or one burst earlier. A device therefore charges an operation after its
//! size is known, for example after it has received a frame. An operation larger than the burst
//! needs no special case, because it only delays the next one for longer.
//!
//! The limiter has no tokens to refill and no timer. Devices on different threads can share it, and
//! its rates can change while they use it.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod budget;
mod synchronization;
mod throttled_time;

use std::iter;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

use budget::Budget;
use kiln_units::ByteSize;
use throttled_time::ThrottledTime;

/// An amount per second, with a burst.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rate {
    /// The amount per second.
    pub per_second: NonZeroU64,
    /// The amount allowed at once after a period below the rate. The default is 100 ms worth of the
    /// rate.
    ///
    /// The minimum is 5 ms worth of the rate, because thread wake-ups are not accurate to the
    /// microsecond.
    pub burst: Option<u64>,
}

/// The limits for bytes and for operations. `None` is unlimited.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RateLimit {
    /// The rate of bytes.
    pub bandwidth: Option<Rate>,
    /// The rate of operations of any size.
    pub operations: Option<Rate>,
}

/// A limit with its current usage. Several queues can share a limiter.
#[derive(Debug)]
pub struct RateLimiter {
    /// The usage of bytes.
    bandwidth: Budget,
    /// The usage of operations.
    operations: Budget,
}

impl RateLimiter {
    /// Returns an unused limiter for this limit.
    #[must_use]
    pub fn new(limit: RateLimit) -> Self {
        Self {
            bandwidth: Budget::new(limit.bandwidth),
            operations: Budget::new(limit.operations),
        }
    }

    /// Replaces the limit and forgets all usage. The caller must wake up the tasks that are paused
    /// for this limiter, so that they call [`RateLimits::paused_until`] again.
    pub fn change(&self, limit: RateLimit) {
        self.bandwidth.change(limit.bandwidth);
        self.operations.change(limit.operations);
    }

    /// Returns both budgets, each with the amount that an operation of this size uses.
    fn costs(&self, size: ByteSize) -> [(&Budget, u64); 2] {
        [(&self.bandwidth, size.as_u64()), (&self.operations, 1)]
    }

    /// Whether at least one of the rates is limited.
    fn is_limited(&self) -> bool {
        self.bandwidth.is_limited() || self.operations.is_limited()
    }
}

/// The limiters that apply to one queue of a device. Clones share all state.
#[derive(Clone, Debug)]
pub struct RateLimits {
    /// The limiter of this queue only.
    own: Arc<RateLimiter>,
    /// The limiter of a group of queues, if this queue belongs to one.
    shared: Option<Arc<RateLimiter>>,
    /// The time that the queue was paused.
    throttled: Arc<ThrottledTime>,
}

impl RateLimits {
    /// Returns the limiters of a queue with its own limit and, optionally, the limiter of a group.
    #[must_use]
    pub fn new(own: RateLimit, shared: Option<Arc<RateLimiter>>) -> Self {
        Self {
            own: Arc::new(RateLimiter::new(own)),
            shared,
            throttled: Arc::default(),
        }
    }

    /// Returns the limiter of this queue only.
    #[must_use]
    pub fn own(&self) -> &RateLimiter {
        &self.own
    }

    /// Ends the current pause in the throttled time, if there is one, because a limit has changed.
    /// The caller must wake up the task of the queue afterwards.
    pub fn end_pause(&self) {
        self.throttled.end_pause(Instant::now());
    }

    /// Returns the time at which the next operation may begin, or `None` if it may begin now.
    #[must_use]
    pub fn paused_until(&self) -> Option<Instant> {
        if self.is_limited() {
            self.pause()
        } else {
            None
        }
    }

    /// Returns the end of the pause that the limits require now, if there is one.
    ///
    /// Most devices have no limit, so this code and the clock access are kept apart from the check
    /// that runs for each operation.
    #[cold]
    fn pause(&self) -> Option<Instant> {
        let now = Instant::now();
        let costs = self
            .limiters()
            .flat_map(|limiter| limiter.costs(ByteSize::ZERO));
        let pauses = costs.filter_map(|(budget, _)| budget.paused_until(now));
        let end = pauses.max()?;
        self.throttled.add_pause(now, end);
        Some(end)
    }

    /// Returns the total time of all pauses, including the rest of the current one.
    #[must_use]
    pub fn throttled(&self) -> Duration {
        self.throttled.total()
    }

    /// Charges an operation of this size, which has begun.
    pub fn spend(&self, size: ByteSize) {
        if self.is_limited() {
            self.charge(size);
        }
    }

    /// Charges an operation of this size to all budgets.
    #[cold]
    fn charge(&self, size: ByteSize) {
        let now = Instant::now();
        for (budget, amount) in self.limiters().flat_map(|limiter| limiter.costs(size)) {
            budget.spend(amount, now);
        }
    }

    /// Returns all limiters that apply to the queue.
    fn limiters(&self) -> impl Iterator<Item = &RateLimiter> {
        iter::once(&*self.own).chain(self.shared.as_deref())
    }

    /// Whether at least one limiter has a rate.
    fn is_limited(&self) -> bool {
        self.limiters().any(RateLimiter::is_limited)
    }
}

impl Default for RateLimits {
    /// Returns the limiters of a queue without a limit.
    fn default() -> Self {
        Self::new(RateLimit::default(), None)
    }
}

#[cfg(test)]
mod tests;
