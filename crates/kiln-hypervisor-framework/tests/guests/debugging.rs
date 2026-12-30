//! A guest that debugs itself.

use crate::guest::{Access, DEVICE, Guest, VECTORS, guest_code, power_off, write};

guest_code! {
    /// Executes a single instruction, which reads the device. The following ones count in X2.
    fn step_over_read() {
        "mov x9, #0x20000000"
        "mov x2, #0"
        // MDSCR_EL1: single steps, also in the kernel.
        "mov x1, #0x2001"
        "msr mdscr_el1, x1"
        "adr x1, 1f"
        "msr elr_el1, x1"
        // The current mode, with one step and without the mask for debug exceptions.
        "mov x1, #0x1c5"
        "orr x1, x1, #0x200000"
        "msr spsr_el1, x1"
        "isb"
        "eret"
        "1:"
        "ldr x1, [x9]"
        "add x2, x2, #1"
        "add x2, x2, #1"
    }

    /// An exception vector that reports X2 and the class of the exception.
    fn report_step() {
        "str x2, [x9, #0x200]"
        "mrs x1, esr_el1"
        "lsr x1, x1, #26"
        "str x1, [x9, #0x208]"
    }
}

/// The class of the exception after a step in the kernel.
const STEP: u64 = 0x33;

#[test]
#[ignore = "needs Hypervisor.framework"]
fn an_access_of_a_device_is_one_step() {
    let mut guest = Guest::new(&[step_over_read(), power_off()]);
    guest.load(VECTORS + 0x200, &[report_step(), power_off()]);
    let expected = [
        Access::Read(DEVICE, 8),
        write(DEVICE + 0x200, 0),
        write(DEVICE + 0x208, STEP),
    ];
    assert_eq!(guest.run(), expected);
}
