//! Counters of the vsock device.

use kiln_metrics::{Counter, Gauge};
use kiln_units::ByteSize;

use crate::exit_report::ExitReport;

/// The activity of the device since its creation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VsockActivity {
    /// The current number of connections.
    pub connections: u64,
    /// The number of connections that the guest initiated.
    pub begun_by_guest: u64,
    /// The number of connections that host programs requested, including those that the guest
    /// refused.
    pub begun_by_host: u64,
    /// The amount of data that the guest received.
    pub received: ByteSize,
    /// The amount of data that the guest sent.
    pub sent: ByteSize,
}

/// The counters and the exit report. Only the current task of the device updates them.
#[derive(Debug, Default)]
pub(crate) struct VsockCounters {
    /// The current number of connections.
    pub(crate) connections: Gauge,
    /// The number of connections that the guest initiated.
    pub(crate) begun_by_guest: Counter,
    /// The number of connections that host programs requested.
    pub(crate) begun_by_host: Counter,
    /// The number of bytes that the guest received.
    pub(crate) received: Counter,
    /// The number of bytes that the guest sent.
    pub(crate) sent: Counter,
    /// The exit code that the guest has reported.
    pub(crate) exit_report: ExitReport,
}

impl VsockCounters {
    /// Returns the current values.
    pub(crate) fn activity(&self) -> VsockActivity {
        VsockActivity {
            connections: self.connections.value(),
            begun_by_guest: self.begun_by_guest.total(),
            begun_by_host: self.begun_by_host.total(),
            received: ByteSize::from_bytes(self.received.total()),
            sent: ByteSize::from_bytes(self.sent.total()),
        }
    }
}
