//! The counter of a Linux host, which programs read from the processor.
#![expect(unsafe_code, reason = "the counter is a system register")]

use std::arch::asm;

/// Returns the counter of the host on which the counters of a guest are based.
#[must_use]
pub fn host_counter() -> u64 {
    let counter: u64;
    // SAFETY: Linux allows programs to read this register. The instructions change no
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
    // SAFETY: Linux allows programs to read this register. The instruction changes no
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
