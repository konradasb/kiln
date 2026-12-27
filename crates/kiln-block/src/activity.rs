//! I/O statistics of a disk.

use std::time::Duration;

use kiln_metrics::{Counter, Traffic, TrafficCounter};
use kiln_units::ByteSize;

use crate::request::Status;

/// The I/O of a guest on a disk since the creation of the device.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DiskActivity {
    /// The data that the guest has read.
    pub read: Traffic,
    /// The data that the guest has written.
    pub written: Traffic,
    /// The number of completed flushes.
    pub flushes: u64,
    /// The number of valid requests that the host failed to execute.
    pub failures: u64,
    /// The number of invalid requests, which also fail.
    pub invalid_requests: u64,
    /// The time during which the rate limits blocked the queues.
    pub throttled: Duration,
}

/// An operation of the guest on a disk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DiskOperation {
    /// A read of this size.
    Read(ByteSize),
    /// A write of this size.
    Write(ByteSize),
    /// A flush.
    Flush,
}

/// The counters of one queue of a disk. Only the task that serves the queue updates them, so there
/// is a single writer.
#[derive(Debug, Default)]
pub(crate) struct DiskCounters {
    /// The bytes read.
    read: TrafficCounter,
    /// The bytes written.
    written: TrafficCounter,
    /// The completed flushes.
    flushes: Counter,
    /// The valid requests that the host failed to execute.
    failures: Counter,
    /// The invalid requests.
    invalid_requests: Counter,
}

impl DiskCounters {
    /// Counts a completed request.
    pub(crate) fn record(&self, operation: Option<DiskOperation>, status: Status) {
        match (status, operation) {
            (Status::Done, Some(DiskOperation::Read(size))) => self.read.record(size),
            (Status::Done, Some(DiskOperation::Write(size))) => self.written.record(size),
            (Status::Done, Some(DiskOperation::Flush)) => self.flushes.increment(),
            (Status::Failed, _) => self.failures.increment(),
            (Status::Invalid, _) => self.invalid_requests.increment(),
            // Linux requests the ID, and a driver may probe for unsupported operations.
            (Status::Done, None) | (Status::Unsupported, _) => {}
        }
    }

    /// Adds the counters to `activity`.
    pub(crate) fn add_to(&self, activity: &mut DiskActivity) {
        activity.read.include(self.read.total());
        activity.written.include(self.written.total());
        activity.flushes = activity.flushes.saturating_add(self.flushes.total());
        activity.failures = activity.failures.saturating_add(self.failures.total());
        activity.invalid_requests = activity
            .invalid_requests
            .saturating_add(self.invalid_requests.total());
    }
}
