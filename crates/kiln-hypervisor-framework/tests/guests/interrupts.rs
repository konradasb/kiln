//! Interrupts from pins, messages and the virtual timer.

use kiln_hypervisor::{InterruptMessage, VcpuStop};

use crate::guest::{ADDRESSES, DEVICE, Guest, VECTORS, guest_code, write};

guest_code! {
    /// Enables the interrupt controller, the timer, and the shared interrupts 32 to 95.
    fn enable_interrupts() {
        // The redistributor: wake it up, and enable all private interrupts in group 1.
        "mov x0, #0x10000000"
        "str wzr, [x0, #0x14]"
        "1:"
        "ldr w1, [x0, #0x14]"
        "tbnz w1, #2, 1b"
        "add x0, x0, #0x10000"
        "mov w1, #-1"
        "str w1, [x0, #0x80]"
        "mov w1, #0x08000000"
        "str w1, [x0, #0x100]"
        // The distributor: affinity routing, group 1, and edge-triggered interrupts.
        "mov x0, #0x08000000"
        "mov w1, #0x12"
        "str w1, [x0]"
        "mov w1, #-1"
        "str w1, [x0, #0x84]"
        "str w1, [x0, #0x88]"
        "mov w2, #0xaaaaaaaa"
        "str w2, [x0, #0xc08]"
        "str w2, [x0, #0xc0c]"
        "str w2, [x0, #0xc10]"
        "str w2, [x0, #0xc14]"
        "str w1, [x0, #0x104]"
        "str w1, [x0, #0x108]"
        // The interface of the vCPU.
        "mov x1, #0xff"
        "msr s3_0_c4_c6_0, x1"
        "mov x1, #1"
        "msr s3_0_c12_c12_7, x1"
        "isb"
        "msr daifclr, #2"
    }

    /// Starts the timer, which expires after 10,000 ticks.
    fn start_timer() {
        "mrs x1, cntvct_el0"
        "mov x2, #10000"
        "add x1, x1, x2"
        "msr cntv_cval_el0, x1"
        "mov x1, #1"
        "msr cntv_ctl_el0, x1"
        "isb"
    }

    /// Reports that the guest is ready, and waits for interrupts.
    fn wait_for_interrupts() {
        "mov x9, #0x20000000"
        "str xzr, [x9]"
        "1:"
        "wfi"
        "b 1b"
    }

    /// The handler of an interrupt: disables the timer, and reports the number of the interrupt.
    fn report_interrupt() {
        "mov x28, #0x20000000"
        "mrs x29, s3_0_c12_c12_0"
        "msr cntv_ctl_el0, xzr"
        "msr s3_0_c12_c12_1, x29"
        "str x29, [x28]"
        "eret"
    }
}

/// Returns a guest that reports each interrupt.
fn guest(code: &[&[u8]]) -> Guest {
    let guest = Guest::new(code);
    guest.load(VECTORS + 0x280, &[report_interrupt()]);
    guest
}

/// Returns a message with this content.
fn message(address: u64, data: u32) -> InterruptMessage {
    InterruptMessage {
        address,
        data,
        device_id: 0,
    }
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn the_timer_interrupts_the_guest() {
    let mut guest = guest(&[enable_interrupts(), start_timer(), wait_for_interrupts()]);
    let running = guest.run_on_thread();
    running.wait_for(2);
    let (stop, accesses) = running.interrupt();
    assert_eq!(stop, VcpuStop::Interrupted);
    assert!(accesses.contains(&write(DEVICE, 27)), "{accesses:?}");
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn pins_and_messages_interrupt_the_guest() {
    let mut guest = guest(&[enable_interrupts(), wait_for_interrupts()]);
    let running = guest.run_on_thread();
    running.wait_for(1);
    let register = ADDRESSES.message_controller.as_u64() + 0x40;
    guest.vm.raise_pin(3);
    running.wait_for(2);
    guest.vm.raise_interrupt(message(register, 70));
    running.wait_for(3);
    // The guest can program any of these messages.
    let lost = [
        (register, 35),
        (register, u32::MAX),
        (register + 4, 71),
        (u64::MAX, 72),
        (0, 0),
    ];
    for (address, data) in lost {
        guest.vm.raise_interrupt(message(address, data));
    }
    guest.vm.raise_pin(32);
    guest.vm.raise_pin(3);
    running.wait_for(4);
    let (_, accesses) = running.interrupt();
    let expected = [0, 35, 70, 35].map(|value| write(DEVICE, value));
    assert_eq!(accesses, expected);
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_reset_disables_the_interrupts() {
    let mut guest = guest(&[enable_interrupts(), wait_for_interrupts()]);
    assert!(!guest.vm.is_interrupt_enabled(3).unwrap());
    let running = guest.run_on_thread();
    running.wait_for(1);
    let (stop, _) = running.interrupt();
    assert_eq!(stop, VcpuStop::Interrupted);
    assert!(guest.vm.is_interrupt_enabled(3).unwrap());
    assert!(!guest.vm.is_interrupt_enabled(64).unwrap());
    guest.vm.reset_interrupt_controller().unwrap();
    assert!(!guest.vm.is_interrupt_enabled(3).unwrap());
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn the_interrupt_controller_starts_once() {
    let guest = Guest::new(&[enable_interrupts()]);
    assert!(guest.vm.start_interrupt_controller(&ADDRESSES).is_err());
}
