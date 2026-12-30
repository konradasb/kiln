//! Accesses of devices, and the end of the guest.

use kiln_hypervisor::VcpuStop;

use crate::guest::{Access, DEVICE, Guest, Recorder, guest_code, power_off, write};

guest_code! {
    /// Accesses the device with all sizes.
    fn access_device() {
        "mov x9, #0x20000000"
        "mov w0, #0x1234"
        "strh w0, [x9]"
        "str xzr, [x9, #8]"
        "ldrb w1, [x9, #4]"
        "str x1, [x9, #16]"
        "ldrsb x1, [x9]"
        "str x1, [x9, #16]"
        "ldrsh w1, [x9]"
        "str x1, [x9, #16]"
        "ldr x1, [x9]"
        "str x1, [x9, #16]"
        "ldr xzr, [x9]"
    }

    /// Resets the machine.
    fn reset() {
        "mov x0, #0x84000000"
        "add x0, x0, #9"
        "hvc #0"
    }
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_guest_accesses_devices_and_ends() {
    let mut guest = Guest::new(&[access_device(), power_off()]);
    let expected = [
        Access::Write(DEVICE, vec![0x34, 0x12]),
        write(DEVICE + 8, 0),
        Access::Read(DEVICE + 4, 1),
        write(DEVICE + 16, 0x80),
        Access::Read(DEVICE, 1),
        write(DEVICE + 16, 0xffff_ffff_ffff_ff80),
        Access::Read(DEVICE, 2),
        write(DEVICE + 16, 0xffff_8180),
        Access::Read(DEVICE, 8),
        write(DEVICE + 16, 0x8786_8584_8382_8180),
        Access::Read(DEVICE, 8),
    ];
    assert_eq!(guest.run(), expected);
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_guest_resets_the_machine() {
    let mut guest = Guest::new(&[reset()]);
    let stop = guest.vcpu().run(&Recorder::default()).unwrap();
    assert_eq!(stop, VcpuStop::Reset);
}
