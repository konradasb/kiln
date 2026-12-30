//! The ACPI tables as seen by Linux.

use crate::machine::{run_script, spec_with_root};

/// The parts of the kernel log that prove the use of the tables.
#[cfg(target_arch = "x86_64")]
const EXPECTED: [&str; 3] = [
    "IOAPIC[0]: apic_id 0, version 17, address 0xfec00000, GSI 0-7",
    "PCI: ECAM [mem 0xe0000000-0xe00fffff]",
    "SLEPT 0",
];

/// The part of the kernel log about the receiver of interrupt messages on KVM.
#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
const MESSAGE_CONTROLLER: &str = "ITS@0x0000000008080000";

/// The part of the kernel log about the receiver of interrupt messages on macOS.
#[cfg(target_os = "macos")]
const MESSAGE_CONTROLLER: &str = "GICv2m: range[mem 0x08080000-0x08080fff], SPI[64:1018]";

/// The parts of the kernel log that prove the use of the tables.
#[cfg(target_arch = "aarch64")]
const EXPECTED: [&str; 7] = [
    "efi: EFI v2.10 by Kiln",
    "ACPI: Using GIC for interrupt routing",
    MESSAGE_CONTROLLER,
    "psci: PSCIv1.",
    "SMP: Total of 2 processors activated",
    "rtc-efi rtc-efi.0: setting system clock to ",
    "SLEPT 0",
];

#[test]
#[ignore = "needs a lab host"]
fn linux_accepts_the_tables() {
    let mut spec = spec_with_root();
    // An aarch64 machine has ACPI tables only with hotplug.
    spec.lifecycle.hotplug = true;
    spec.cpu.count = 2;
    // The sleep requires the timer of the vCPU, and the output requires the interrupt of the serial
    // port. The kernel also prints its command line, which contains the script but not the exit
    // code.
    let output = run_script(spec, "busybox sleep 0.1; echo SLEPT $?");
    let common = [
        "ACPI: Interpreter enabled",
        "pci_bus 0000:00: root bus resource [mem 0xc0000000-0xdfffffff",
    ];
    for expected in common.iter().chain(&EXPECTED) {
        assert!(output.contains(expected), "no {expected:?} in:\n{output}");
    }
    let complaints = [
        "ACPI Error",
        "ACPI BIOS",
        "ACPI Warning",
        "Firmware Bug",
        // The first word of a line, unlike in the messages about processor vulnerabilities.
        "] WARNING:",
    ];
    for complaint in complaints {
        assert!(!output.contains(complaint), "{complaint:?} in:\n{output}");
    }
}

/// The files are those in which systemd searches for the name of a hypervisor.
#[cfg(target_arch = "aarch64")]
#[test]
#[ignore = "needs a lab host"]
fn programs_recognise_the_vm() {
    let script = "busybox mount -t proc proc /proc; busybox mount -t sysfs sys /sys; \
        busybox cat /proc/device-tree/hypervisor/compatible /sys/class/dmi/id/product_name";
    for (hotplug, expected) in [(false, "linux,kvm"), (true, "KVM virtual machine")] {
        let mut spec = spec_with_root();
        spec.lifecycle.hotplug = hotplug;
        let output = run_script(spec, script);
        assert!(output.contains(expected), "no {expected:?} in:\n{output}");
    }
}
