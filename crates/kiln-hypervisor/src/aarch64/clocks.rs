//! The clocks of an aarch64 guest, independent of the hypervisor.
//!
//! A guest reads the time from two counters of the processor, the virtual and the physical counter.
//! Both are the counter of the host minus an offset, which is the same for all vCPUs of a VM. All
//! counters of a processor have the same constant frequency.

#[cfg(target_os = "macos")]
mod mach_time;
#[cfg(not(target_os = "macos"))]
mod system_registers;

use std::time::Duration;

use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
pub use mach_time::{counter_frequency, host_counter};
#[cfg(not(target_os = "macos"))]
pub use system_registers::{counter_frequency, host_counter};

/// The clocks of the host at the same instant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClockReading {
    /// The wall clock, as the time since the Unix epoch.
    pub wall: Duration,
    /// The counter from which [`host_counter`] reads.
    pub host_counter: u64,
}

/// The counters of a vCPU. Their timers are part of the registers.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VcpuClock {
    /// The virtual counter, from which Linux reads the time.
    pub virtual_counter: u64,
    /// The physical counter, or `None` on a host without an offset for this counter. Such an offset
    /// requires Linux 6.4 on the host.
    pub physical_counter: Option<u64>,
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn the_counter_of_the_host_advances() {
        let first = host_counter();
        std::thread::sleep(Duration::from_millis(1));
        assert!(host_counter() > first);
    }

    #[test]
    fn the_counter_has_its_frequency() {
        let (start, first) = (Instant::now(), host_counter());
        std::thread::sleep(Duration::from_millis(20));
        let (ticks, elapsed) = (host_counter() - first, start.elapsed());
        let expected = elapsed.as_nanos() * u128::from(counter_frequency()) / 1_000_000_000;
        let difference = u128::from(ticks).abs_diff(expected);
        assert!(difference < expected / 10, "{ticks} ticks in {elapsed:?}");
    }
}
