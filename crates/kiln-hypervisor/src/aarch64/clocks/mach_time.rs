//! The counter of macOS on which Hypervisor.framework bases the counter of a guest.
//!
//! The register of the processor is unsuitable. It continues while the Mac sleeps, but the counter
//! of a guest does not. Its frequency is also another one for programs without the entitlement for
//! virtual machines.
#![expect(unsafe_code, reason = "the counter is a function of the system")]

/// The length of a tick in nanoseconds, as a fraction.
#[repr(C)]
struct TickLength {
    /// The numerator.
    numerator: u32,
    /// The denominator.
    denominator: u32,
}

unsafe extern "C" {
    /// Returns the counter.
    safe fn mach_absolute_time() -> u64;

    /// Writes the length of a tick, and returns zero.
    safe fn mach_timebase_info(length: &mut TickLength) -> i32;
}

/// Returns the counter of the host on which the counters of a guest are based.
#[must_use]
pub fn host_counter() -> u64 {
    mach_absolute_time()
}

/// Returns the frequency of all counters of this host, in Hz. The guest reads the same frequency.
#[must_use]
pub fn counter_frequency() -> u64 {
    let mut length = TickLength {
        numerator: 1,
        denominator: 1,
    };
    // The function has no error for a valid pointer.
    mach_timebase_info(&mut length);
    let ticks = u64::from(length.denominator).saturating_mul(1_000_000_000);
    ticks.checked_div(length.numerator.into()).unwrap_or(0)
}
