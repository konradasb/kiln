//! The table of the timers that are part of each aarch64 vCPU (GTDT).

use crate::{AcpiError, table};

/// The version of the table in ACPI 6.5.
const REVISION: u8 = 3;

/// The interrupts of the timers: the secure and the non-secure physical timer, the virtual timer,
/// and the timer of the hypervisor mode.
const INTERRUPTS: [u32; 4] = [29, 30, 27, 26];

/// The timers keep running while a vCPU is idle. Their interrupts are level-triggered and active
/// high.
const FLAGS: u32 = 1 << 2;

/// The address of a register block that does not exist.
const NO_ADDRESS: [u8; 8] = [0xff; 8];

/// Returns the table.
pub(crate) fn table() -> Result<Vec<u8>, AcpiError> {
    // The registers for the control of the system counter, and a reserved field.
    let mut content = [&NO_ADDRESS[..], &[0; 4]].concat();
    for interrupt in INTERRUPTS {
        content.extend(interrupt.to_le_bytes());
        content.extend(FLAGS.to_le_bytes());
    }
    // The registers for reading the system counter.
    content.extend(NO_ADDRESS);
    // The list of additional timers, and the virtual timer of the hypervisor mode.
    content.extend([0; 16]);
    table::table(*b"GTDT", REVISION, &content)
}
