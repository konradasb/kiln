//! Boots all kernel formats of x86-64.

use std::fs::File;
use std::io::Read;

use kiln_boot::{BootSources, FirmwareTables, plan};
use kiln_cpu::{CpuSettings, HostProcessor, OptionalFeatures};
use kiln_hypervisor::Hypervisor;
use kiln_kvm::Kvm;
use kiln_lab_files::{lab_directory, lab_kernel};
use kiln_memory::{Backing, GuestMemory, x86_64_layout};
use kiln_test_files::unlinked_file;
use kiln_units::ByteSize;

use crate::{check_output, initramfs, run_until_reset};

/// The first serial port.
const SERIAL_PORT: u64 = 0x3f8;

/// Boots a kernel with an initramfs that contains an invalid init program. The kernel therefore
/// panics and resets. Returns the console output.
fn boot(kernel: &File, size: ByteSize) -> String {
    let memory = GuestMemory::new(&x86_64_layout(size), Backing::Memfd).unwrap();
    let initramfs = initramfs();
    let sources = BootSources {
        kernel,
        initramfs: Some(&initramfs),
        arguments: "earlyprintk=serial,ttyS0,115200,keep reboot=t panic=-1 kiln.test=1",
    };
    let plan = plan(&memory, &sources).unwrap();
    let entry = plan.entry();
    let guest = plan.write(&memory, &FirmwareTables::default()).unwrap();
    guest.images.load(&memory).unwrap();

    let kvm = Kvm::open().unwrap();
    let vm = kvm.create_vm().unwrap();
    vm.add_memory(&memory).unwrap();
    let vcpu = vm.create_vcpu(0).unwrap();
    let settings = CpuSettings {
        max_vcpus: 1,
        optional_features: OptionalFeatures::default(),
    };
    let host = HostProcessor::read(&kvm).unwrap();
    let processor = kiln_cpu::describe(&*vcpu, &host, &settings, 0).unwrap();
    kiln_cpu::prepare(&*vcpu, &processor).unwrap();
    entry.apply(&*vcpu).unwrap();
    run_until_reset(vec![vcpu], SERIAL_PORT)
}

/// Checks that a kernel found its command line, all memory and the initramfs.
fn check(output: &str, megabytes: u32) {
    // The error code means "exec format error", so the kernel has read the file.
    let expected = ["kiln.test=1", "Failed to execute /init (error -8)"];
    // Messages about an incorrect description of the processor.
    let unexpected = [
        "fast string",
        "broken microcode",
        "update microcode",
        "MTRRs disabled",
        "mismatch",
        "unstable",
    ];
    check_output(output, &expected, &unexpected);
    let last = u64::from(megabytes) * 1024 * 1024 - 1;
    let range = format!("{last:x}] usable");
    let found = output.lines().any(|line| line.ends_with(&range));
    assert!(found, "no {range:?} in:\n{output}");
}

#[test]
#[ignore = "needs a lab host"]
fn vmlinux_boots_with_pvh() {
    check(
        &boot(&File::open(lab_kernel()).unwrap(), ByteSize::from_mib(256)),
        256,
    );
}

#[test]
#[ignore = "needs a lab host"]
fn bz_image_boots_with_the_64_bit_protocol() {
    check(
        &boot(
            &File::open(lab_directory().join("guest/bzImage-x86_64")).unwrap(),
            ByteSize::from_mib(256),
        ),
        256,
    );
}

#[test]
#[ignore = "needs a lab host"]
fn vmlinux_without_pvh_boots_with_the_64_bit_protocol() {
    let mut kernel = Vec::new();
    File::open(lab_kernel())
        .unwrap()
        .read_to_end(&mut kernel)
        .unwrap();
    // Invalidate the note with the PVH entry point.
    let note = [&18_u32.to_le_bytes()[..], b"Xen\0"].concat();
    let position = kernel
        .windows(note.len())
        .position(|window| window == note)
        .unwrap();
    kernel[position] = 0;
    check(&boot(&unlinked_file(&kernel), ByteSize::from_mib(256)), 256);
}
