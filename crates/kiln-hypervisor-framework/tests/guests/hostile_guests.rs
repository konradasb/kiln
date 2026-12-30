//! Guests that do what no operating system does. None of them can end or block the VMM.

use std::fs::{self, File};

use kiln_hypervisor::{HypervisorError, RegisterId, VcpuStop};
use kiln_memory::Backing;
use kiln_units::GuestAddress;

use crate::guest::{Access, DEVICE, Guest, RAM, Recorder, exception, guest_code, power_off, write};

guest_code! {
    /// Accesses the device with instructions that the processor does not describe.
    fn access_undescribed() {
        "mov x1, #0x300000"
        "msr cpacr_el1, x1"
        "isb"
        "mov x9, #0x20000000"
        "ldp x1, x2, [x9]"
        "stp x1, x2, [x9, #16]"
        "ldr q0, [x9, #32]"
        "ldr x1, [x9], #8"
        "dc civac, x9"
    }

    /// Calls functions of the firmware that do not exist, and reports the results.
    fn call_unknown_functions() {
        "mov x9, #0x20000000"
        "mov x0, #0x84000000"
        "add x0, x0, #0xff"
        "hvc #0"
        "str x0, [x9]"
        "mov x0, #-1"
        "hvc #0"
        "str x0, [x9]"
        // The constant is not that of the calling convention.
        "mov x0, #0x84000000"
        "hvc #1"
        "str x0, [x9]"
        // The version of PSCI, with the other instruction.
        "mov x0, #0x84000000"
        "smc #0"
        "str x0, [x9]"
    }

    /// Jumps to the device, whose handler returns to the caller.
    fn execute_device() {
        "mov x9, #0x20000000"
        "br x9"
    }

    /// Accesses system registers that do not exist, or that the framework does not implement.
    fn access_system_registers() {
        "mov x9, #0x20000000"
        "msr oslar_el1, xzr"
        "mrs x1, oslsr_el1"
        "str x1, [x9]"
        "mrs x1, s3_3_c15_c2_0"
        "mrs x1, sctlr_el2"
    }

    /// Enables the MMU with a page table in the device.
    fn walk_page_table_in_device() {
        "mov x9, #0x20000000"
        "msr ttbr0_el1, x9"
        "mov x1, #25"
        "msr tcr_el1, x1"
        "mrs x1, sctlr_el1"
        "orr x1, x1, #1"
        "isb"
        "msr sctlr_el1, x1"
        "isb"
        "b ."
    }

    /// Reads RAM at 64 KiB.
    fn read_far_page() {
        "mov x9, #0x100000000"
        "add x9, x9, #0x10000"
        "ldr x1, [x9]"
    }

    /// Causes an exception.
    fn undefined() {
        "udf #0"
    }
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn an_undescribed_access_is_aborted() {
    let mut guest = Guest::new(&[access_undescribed(), power_off()]);
    let abort = 0x9600_0010;
    let expected = [
        exception(abort, DEVICE).to_vec(),
        exception(abort, DEVICE + 16).to_vec(),
        exception(abort, DEVICE + 32).to_vec(),
        // The processor does not describe an instruction that also changes its base register.
        exception(abort, DEVICE).to_vec(),
    ];
    assert_eq!(guest.run(), expected.concat());
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn an_unknown_firmware_call_returns_an_error() {
    let mut guest = Guest::new(&[call_unknown_functions(), power_off()]);
    let expected = [u64::MAX, u64::MAX, u64::MAX, 0x1_0000];
    assert_eq!(guest.run(), expected.map(|value| write(DEVICE, value)));
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn an_execution_without_memory_is_aborted() {
    let mut guest = Guest::new(&[execute_device()]);
    // The handler continues with the next address of the device, and so on. The test therefore
    // interrupts the guest.
    let (stop, accesses) = guest.run_on_thread().interrupt();
    assert_eq!(stop, VcpuStop::Interrupted);
    let expected = [
        exception(0x8600_0010, DEVICE),
        exception(0x8600_0010, DEVICE + 4),
    ];
    assert_eq!(accesses[..4], expected.concat());
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn an_unknown_system_register_is_undefined() {
    let mut guest = Guest::new(&[access_system_registers(), power_off()]);
    let accesses = guest.run();
    assert_eq!(accesses[0], write(DEVICE, 1 << 3));
    let syndromes = accesses.iter().filter(|access| {
        matches!(access, Access::Write(address, value)
            if *address == DEVICE + 0x100 && *value == 0x200_0000_u64.to_le_bytes())
    });
    assert_eq!(syndromes.count(), 2, "{accesses:?}");
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_page_table_without_memory_causes_no_device_access() {
    let mut guest = Guest::new(&[walk_page_table_in_device()]);
    let (stop, accesses) = guest.run_on_thread().interrupt();
    assert_eq!(stop, VcpuStop::Interrupted);
    assert_eq!(accesses, []);
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_guest_without_a_valid_handler_can_be_stopped() {
    // The last address has memory, whose zeros are an undefined instruction.
    for vectors in [DEVICE, 0, u64::MAX, RAM + 0x1_0000] {
        let mut guest = Guest::new(&[undefined()]);
        let vcpu = guest.vcpu();
        vcpu.set_register(RegisterId::EXCEPTION_VECTORS, vectors)
            .unwrap();
        let (stop, _) = guest.run_on_thread().interrupt();
        assert_eq!(stop, VcpuStop::Interrupted);
    }
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn lost_memory_is_an_error() {
    let path = std::env::temp_dir().join(format!("kiln-lost-memory-{}", std::process::id()));
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    fs::remove_file(&path).unwrap();
    file.set_len(1 << 20).unwrap();
    let backing = Backing::File(file.try_clone().unwrap());
    let mut guest = Guest::with_backing(backing, &[read_far_page(), power_off()]);
    guest.start_interrupt_controller();
    file.set_len(0xc000).unwrap();
    let error = guest.vcpu().run(&Recorder::default()).unwrap_err();
    let expected = GuestAddress::new(RAM + 0x1_0000);
    assert!(
        matches!(error, HypervisorError::MemoryFault { address } if address == expected),
        "{error}"
    );
}
