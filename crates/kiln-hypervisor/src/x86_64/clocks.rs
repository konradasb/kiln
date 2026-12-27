//! The clocks of an x86-64 guest, independent of the hypervisor.
//!
//! A guest has several clocks: the paravirtual clock of the VM, and a time stamp counter (TSC) in
//! each vCPU. They must be consistent, but cannot be read simultaneously. The value of each clock
//! is therefore computed for the instant of a common [`ClockReading`].

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The clock of a VM and the clocks of the host at the same instant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClockReading {
    /// The paravirtual clock of the guest, which counts its running time.
    pub guest: Duration,
    /// The wall clock of the host, as the time since the Unix epoch.
    pub wall: Duration,
    /// The TSC of the host.
    pub host_counter: u64,
}

/// The TSC and the timer of a vCPU.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VcpuClock {
    /// The value of the TSC.
    pub time_stamp_counter: u64,
    /// The TSC value at which the timer raises an interrupt, or 0 if the timer is off.
    pub timer_deadline: u64,
}
