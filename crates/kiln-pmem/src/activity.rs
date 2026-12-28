//! Statistics of a pmem device.

use std::time::Duration;

use kiln_metrics::Counter;

/// The syncs of an image since the creation of its device. The device sees no other I/O of the
/// guest.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PmemActivity {
    /// The number of completed syncs. One sync can answer several flushes of the guest. A read-only
    /// image needs none.
    pub syncs: u64,
    /// The number of syncs that failed.
    pub failures: u64,
    /// The time during which the rate limit blocked the queue.
    pub throttled: Duration,
}

/// The counters of a device. Only the task that serves the queue updates them, so there is a single
/// writer.
#[derive(Debug, Default)]
pub(crate) struct PmemCounters {
    /// The completed syncs.
    pub(crate) syncs: Counter,
    /// The failed syncs.
    pub(crate) failures: Counter,
}
