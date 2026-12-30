//! The clocks of an aarch64 guest, independent of the hypervisor.
//!
//! A guest reads the time from two counters of the processor, the virtual and the physical counter.
//! Both are the counter of the host minus an offset, which is the same for all vCPUs of a VM. All
//! counters of a processor have the same constant frequency.
#![expect(unsafe_code, reason = "the counter is a system register")]

use std::arch::asm;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The clocks of the host at the same instant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClockReading {
    /// The wall clock, as the time since the Unix epoch.
    pub wall: Duration,
    /// The virtual counter.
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

/// Returns the virtual counter of the host.
#[must_use]
pub fn host_counter() -> u64 {
    let counter: u64;
    // SAFETY: Linux and macOS allow programs to read this register. The instructions change no
    // memory and no other register. The barrier prevents a read before the preceding instructions.
    unsafe {
        asm!(
            "isb",
            "mrs {counter}, cntvct_el0",
            counter = out(reg) counter,
            options(nomem, nostack, preserves_flags),
        );
    }
    counter
}

/// Returns the frequency of all counters of this host, in Hz. The guest reads the same frequency.
#[must_use]
pub fn counter_frequency() -> u64 {
    let frequency: u64;
    // SAFETY: Linux and macOS allow programs to read this register. The instruction changes no
    // memory and no other register.
    unsafe {
        asm!(
            "mrs {frequency}, cntfrq_el0",
            frequency = out(reg) frequency,
            options(nomem, nostack, preserves_flags),
        );
    }
    frequency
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
