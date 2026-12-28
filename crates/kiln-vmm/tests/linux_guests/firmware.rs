//! Guests that boot through UEFI firmware.
//!
//! The firmware starts a small program from a disk instead of Linux. The kernel of the lab has no
//! support for EFI, because no benchmark needs it.

mod boot_disk;
mod host_device_bars;
mod program;

use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, thread};

use kiln_error_codes::ErrorCode;
use kiln_lab_files::{firmware, lab_kernel};
use kiln_spec::{DiskSpec, MemoryLoad, OnReboot, SerialOutput, VmSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, PausedMachine, Vm, VmState};

use crate::scratch_file::ScratchFile;
use crate::snapshots::{restore, save_paused};
use boot_disk::boot_disk;
use program::{GREETING, ROUND, WRONG_ROUND, program};

/// The time limit for the firmware. EDK2 takes about two seconds.
const DEADLINE: Duration = Duration::from_secs(40);

/// Returns a VM that boots through this firmware from a disk.
fn spec(firmware: &Path, disk: &Path, output: &Path) -> VmSpec {
    let mut spec = VmSpec::default();
    spec.boot.firmware = Some(firmware.to_owned());
    spec.memory.size = ByteSize::from_mib(256);
    spec.cpu.count = 2;
    spec.disks.push(DiskSpec::new(disk));
    spec.serial.output = SerialOutput::File;
    spec.serial.path = Some(output.to_owned());
    spec.lifecycle.on_reboot = OnReboot::Restart;
    spec
}

/// Returns the output of the guest. EDK2 also prints control sequences, which are ASCII.
fn printed(output: &Path) -> String {
    String::from_utf8_lossy(&fs::read(output).unwrap()).into_owned()
}

/// Waits until the output of the guest meets a condition.
fn wait_until(vm: &mut Vm, output: &Path, is_met: impl Fn(&str) -> bool) {
    let deadline = Instant::now() + DEADLINE;
    loop {
        let printed = printed(output);
        assert!(!printed.contains(WRONG_ROUND), "{printed}");
        if is_met(&printed) {
            return;
        }
        assert!(Instant::now() < deadline, "{printed}");
        vm.take_events();
        assert_eq!(vm.state(), VmState::Running, "{:?}", vm.stop_cause());
        thread::sleep(Duration::from_millis(5));
    }
}

/// Boots, reboots, saves and restores a guest with this firmware.
fn boot_and_restore(name: &str) {
    let output = ScratchFile::new(&format!("{name}-output"));
    let disk = ScratchFile::new(&format!("{name}-disk"));
    fs::write(disk.path(), boot_disk(&program())).unwrap();
    let mut vm = Vm::new(spec(&firmware(name), disk.path(), output.path()), None).unwrap();
    vm.act(Action::Start).unwrap();
    let boots = |count| move |printed: &str| printed.matches(GREETING).count() == count;
    let start = Instant::now();
    wait_until(&mut vm, output.path(), boots(1));
    println!("{name} starts the program after {:?}", start.elapsed());
    // The program resets the machine, and the firmware starts it again.
    wait_until(&mut vm, output.path(), boots(2));
    assert_eq!(vm.reboot_count(), 1);
    wait_until(&mut vm, output.path(), |printed| {
        let (_, rounds) = printed.rsplit_once(GREETING).unwrap();
        rounds.matches(ROUND).count() > 1
    });
    vm.act(Action::Pause).unwrap();
    let snapshot = save_paused(&mut vm, &format!("{name}-snapshot"));
    vm.kill();
    drop(vm);

    // The guest continues in the middle of a round. It then boots through the firmware again.
    fs::write(output.path(), "").unwrap();
    let mut vm = restore(&snapshot, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    wait_until(&mut vm, output.path(), |printed| printed.starts_with(ROUND));
    wait_until(&mut vm, output.path(), boots(1));
    vm.kill();
}

#[test]
#[ignore = "needs a lab host"]
fn edk2_starts_the_program_of_a_disk() {
    boot_and_restore("CLOUDHV.fd");
}

#[test]
#[ignore = "needs a lab host"]
fn rust_hypervisor_firmware_starts_the_program_of_a_disk() {
    boot_and_restore("hypervisor-fw");
}

#[test]
#[ignore = "needs a lab host"]
fn a_file_without_firmware_is_refused() {
    let script = ScratchFile::new("not-firmware");
    fs::write(script.path(), "#!/bin/sh\n").unwrap();
    // The bzImage has another entry point, for which a boot loader prepares the registers.
    let compressed = lab_kernel().with_file_name("bzImage-x86_64");
    for file in [script.path(), &compressed] {
        let mut spec = VmSpec::default();
        spec.boot.firmware = Some(file.to_owned());
        let error = PausedMachine::new(spec, None).unwrap_err();
        assert_eq!(error.code(), ErrorCode::KernelNotSupported, "{error}");
        assert!(error.to_string().contains("firmware"), "{error}");
    }
}
