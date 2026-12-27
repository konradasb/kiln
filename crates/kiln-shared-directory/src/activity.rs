//! Counters of the device.

use kiln_metrics::{Counter, TrafficCounter};
use kiln_units::ByteSize;
use kiln_virtio::Chain;

/// The activity of a shared directory since the creation of the device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShareActivity {
    /// The number of requests with a reply. The reply can be an error, such as
    /// a missing file.
    pub requests: u64,
    /// The size of these requests, including the data that the guest wrote.
    pub sent: ByteSize,
    /// The size of the replies, including the data that the guest read.
    pub received: ByteSize,
    /// The number of requests that failed because the file server was unusable.
    pub failures: u64,
    /// Whether the file server is usable.
    pub is_server_running: bool,
}

/// The counters. Only the current task of the device updates them.
#[derive(Debug, Default)]
pub(crate) struct ShareCounters {
    /// The requests with a reply.
    pub(crate) requests: TrafficCounter,
    /// The size of the replies, in bytes.
    pub(crate) received: Counter,
    /// The number of requests without a reply.
    pub(crate) failures: Counter,
}

impl ShareCounters {
    /// Counts a request with a reply of this size.
    pub(crate) fn count(&self, chain: &Chain, size: u32) {
        self.requests.record(chain.readable().size());
        self.received.add(size.into());
    }

    /// Returns the current values, with the state of the file server.
    pub(crate) fn activity(&self, is_server_running: bool) -> ShareActivity {
        let requests = self.requests.total();
        ShareActivity {
            requests: requests.count,
            sent: requests.size,
            received: ByteSize::from_bytes(self.received.total()),
            failures: self.failures.total(),
            is_server_running,
        }
    }
}
