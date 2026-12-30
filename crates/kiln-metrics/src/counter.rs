//! Counters and gauges.

use std::sync::atomic::{AtomicU64, Ordering};

use kiln_units::ByteSize;

/// A counter with a single writer.
///
/// Only one thread at a time may update a counter, such as the thread that serves a device. An
/// update therefore needs no locked instruction. If two threads update the counter at the same
/// time, an update can be lost, without other effects.
#[derive(Debug, Default)]
pub struct Counter(AtomicU64);

impl Counter {
    /// Adds an amount. The counter wraps around at 2^64, which Prometheus treats as a reset.
    pub fn add(&self, amount: u64) {
        let sum = self.0.load(Ordering::Relaxed).wrapping_add(amount);
        self.0.store(sum, Ordering::Relaxed);
    }

    /// Adds one.
    pub fn increment(&self) {
        self.add(1);
    }

    /// Returns the current value.
    pub fn total(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// A value that can increase and decrease.
#[derive(Debug, Default)]
pub struct Gauge(AtomicU64);

impl Gauge {
    /// Sets the value.
    pub fn set(&self, value: u64) {
        self.0.store(value, Ordering::Relaxed);
    }

    /// Returns the current value.
    pub fn value(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// A counter for items with a size, such as frames. Like [`Counter`], it has a single writer.
#[derive(Debug, Default)]
pub struct TrafficCounter {
    /// The number of items.
    count: Counter,
    /// The total size of the items, in bytes.
    bytes: Counter,
}

/// The value of a [`TrafficCounter`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Traffic {
    /// The number of items.
    pub count: u64,
    /// The total size of the items.
    pub size: ByteSize,
}

impl Traffic {
    /// Adds the items of another counter.
    pub fn include(&mut self, other: Self) {
        let bytes = self.size.as_u64().saturating_add(other.size.as_u64());
        self.count = self.count.saturating_add(other.count);
        self.size = ByteSize::from_bytes(bytes);
    }
}

impl TrafficCounter {
    /// Counts an item of this size.
    pub fn record(&self, size: ByteSize) {
        self.count.increment();
        self.bytes.add(size.as_u64());
    }

    /// Returns the current value. During a concurrent update, only one of the two numbers may
    /// include the new item.
    pub fn total(&self) -> Traffic {
        Traffic {
            count: self.count.total(),
            size: ByteSize::from_bytes(self.bytes.total()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traffic_is_counted_with_its_size() {
        let counter = TrafficCounter::default();
        assert_eq!(counter.total(), Traffic::default());
        counter.record(ByteSize::from_kib(4));
        counter.record(ByteSize::ZERO);
        let expected = Traffic {
            count: 2,
            size: ByteSize::from_kib(4),
        };
        assert_eq!(counter.total(), expected);
        let mut sum = expected;
        sum.include(expected);
        assert_eq!((sum.count, sum.size), (4, ByteSize::from_kib(8)));
    }

    #[test]
    fn a_counter_begins_again_after_its_end() {
        let counter = Counter::default();
        counter.add(u64::MAX);
        counter.add(3);
        assert_eq!(counter.total(), 2);
    }
}
