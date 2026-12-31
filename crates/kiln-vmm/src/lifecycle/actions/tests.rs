//! A test of the overlay of a VM whose vCPUs fail.

use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, Instant};
use std::{env, process, thread};

use kiln_lab_files::{lab_kernel, lab_root_disk};
use kiln_spec::{DiskSpec, SerialOutput, VmSpec};

use super::*;

/// The init program of the guest. Its first boot writes to the second disk without a flush. A
/// later one powers off if the disk contains this data.
const SCRIPT: &str = "[ $(busybox head -c 7 /dev/vdb) = written ] && busybox poweroff -f; \
    echo written | busybox dd of=/dev/vdb bs=512 conv=sync oflag=direct; busybox sleep 1000";

/// An operation that needs working vCPUs.
type Operation = fn(PausedMachine) -> Result<(), MachineError>;

/// Returns the spec of a VM with this script, and an overlay on its second disk.
fn spec_with_overlay(base: &Path, overlay: &Path) -> VmSpec {
    let mut spec = VmSpec::default();
    spec.boot.kernel = Some(lab_kernel());
    let arguments = format!("root=/dev/vda ro init=/bin/sh -- -c \"{SCRIPT}\"");
    spec.boot.extra_arguments = Some(arguments);
    spec.serial.output = SerialOutput::File;
    spec.serial.path = Some(overlay.with_extension("console"));
    spec.disks.push(DiskSpec {
        read_only: true,
        ..DiskSpec::new(lab_root_disk())
    });
    spec.disks.push(DiskSpec {
        overlay: Some(overlay.to_owned()),
        ..DiskSpec::new(base)
    });
    spec
}

/// Starts a VM.
fn start(spec: &VmSpec) -> Vm {
    let mut vm = Vm::new(spec.clone(), None).unwrap();
    vm.act(Action::Start).unwrap();
    vm
}

/// Runs the guest until it has written to its second disk, and returns the paused machine.
fn machine_with_unwritten_data(spec: &VmSpec) -> PausedMachine {
    let mut vm = start(spec);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let console = fs::read(spec.serial.path.as_ref().unwrap()).unwrap();
        let console = String::from_utf8_lossy(&console);
        // The last line of `dd`.
        if console.contains("512 bytes") {
            break;
        }
        assert!(Instant::now() < deadline, "nothing is written: {console}");
        thread::sleep(Duration::from_millis(10));
    }
    vm.act(Action::Pause).unwrap();
    let Phase::Paused(machine) = vm.take_phase() else {
        unreachable!("the VM is paused");
    };
    *machine
}

#[test]
#[ignore = "needs a lab host"]
fn a_failure_of_the_vcpus_does_not_affect_the_overlays() {
    let directory = env::temp_dir().join(format!("kiln-failed-vcpus-{}", process::id()));
    fs::create_dir(&directory).unwrap();
    let base = directory.join("base");
    File::create(&base).unwrap().set_len(1 << 20).unwrap();
    let operations: [(&str, Operation); 2] = [
        ("resume", |machine| machine.resume().map(drop)),
        ("restart", |machine| machine.restart().map(drop)),
    ];
    for (name, operation) in operations {
        let spec = spec_with_overlay(&base, &directory.join(name));
        let mut machine = machine_with_unwritten_data(&spec);
        machine.end_vcpu_threads();
        operation(machine).unwrap_err();

        let mut vm = start(&spec);
        let deadline = Instant::now() + Duration::from_secs(30);
        while vm.state() != VmState::Stopped {
            assert!(Instant::now() < deadline, "{name}: the data is missing");
            thread::sleep(Duration::from_millis(10));
            vm.process_events();
        }
    }
    fs::remove_dir_all(&directory).unwrap();
}
