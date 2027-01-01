//! The lifecycle of a VM: the valid actions in each state, and their effects.

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, thread};

use kiln_error_codes::ErrorCode;
use kiln_lab_files::lab_root_disk;
use kiln_spec::{DiskSpec, OnReboot, OnStop, SerialOutput, VmSpec};
use kiln_units::ByteSize;
use kiln_vmm::{
    Action, ConsoleClient, Groundwork, MachineError, Provisions, StopReason, Urgency, Vm, VmState,
};

use crate::machine::spec_with_root;
use crate::scratch_file::ScratchFile;

/// Returns a guest that continuously prints to a file.
fn endless(output: &Path) -> VmSpec {
    let mut spec = spec_with_root();
    spec.serial.output = SerialOutput::File;
    spec.serial.path = Some(output.to_owned());
    let script = "while true; do echo TICK; busybox usleep 1000; done";
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{script}\""));
    spec
}

/// Waits until the output of the guest exceeds this size.
fn wait_for_more(output: &Path, length: u64) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while fs::metadata(output).unwrap().len() <= length {
        assert!(Instant::now() < deadline, "the guest does not run");
        thread::sleep(Duration::from_millis(1));
    }
}

/// Waits until the output of a guest that prints constantly has not grown for 100 ms. Returns its
/// size.
fn wait_for_silence(output: &Path) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(60);
    let size = || fs::metadata(output).unwrap().len();
    loop {
        let before = size();
        thread::sleep(Duration::from_millis(100));
        if size() == before {
            return before;
        }
        assert!(Instant::now() < deadline, "the guest still runs");
    }
}

/// Waits until the VM has stopped by itself.
fn wait_for_end(vm: &mut Vm) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while vm.state() == VmState::Running {
        assert!(Instant::now() < deadline, "the guest does not end");
        thread::sleep(Duration::from_millis(1));
        vm.take_events();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_can_be_paused_and_resumed() {
    let file = ScratchFile::new("lifecycle");
    let output = file.path();
    let mut vm = Vm::new(endless(output), None).unwrap();
    assert_eq!(vm.state(), VmState::Created);
    assert!(vm.name().starts_with("vm-"));
    for action in [Action::Pause, Action::Resume] {
        let error = vm.act(action).unwrap_err();
        assert_eq!(error.code(), ErrorCode::StateNotAllowed, "{error}");
    }
    assert_eq!(vm.state(), VmState::Created);

    vm.act(Action::Start).unwrap();
    vm.act(Action::Start).unwrap();
    wait_for_more(output, 0);
    while !fs::read_to_string(output).unwrap().contains("TICK\r\n") {
        thread::sleep(Duration::from_millis(1));
    }

    vm.act(Action::Pause).unwrap();
    vm.act(Action::Pause).unwrap();
    assert_eq!(vm.state(), VmState::Paused);
    vm.act(Action::Start).unwrap_err();
    // Pending output can still be written to the file.
    let length = wait_for_silence(output);

    vm.act(Action::Resume).unwrap();
    wait_for_more(output, length);
    vm.take_events();
    assert_eq!(vm.state(), VmState::Running);

    vm.kill();
    vm.kill();
    assert_eq!(vm.state(), VmState::Stopped);
    assert_eq!(vm.stop_cause().unwrap().reason, StopReason::Killed);
    assert!(vm.events().is_none());
    vm.act(Action::Resume).unwrap_err();
}

// On macOS, the guest starts only after the load of all files.
#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs a lab host"]
fn an_unreadable_boot_file_stops_the_vm() {
    let initramfs = ScratchFile::new("initramfs");
    let path = initramfs.path();
    // The initramfs is loaded last, and large enough that its load is still in progress.
    fs::write(path, vec![1; 512 << 20]).unwrap();
    let mut spec = spec_with_root();
    spec.memory.size = ByteSize::from_gib(1);
    spec.boot.initramfs = Some(path.to_owned());
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(4096)
        .unwrap();
    wait_for_end(&mut vm);
    let stop = vm.stop_cause().unwrap();
    assert_eq!(stop.reason, StopReason::Failed);
    let error = stop.error.as_ref().unwrap();
    assert_eq!(error.code(), ErrorCode::KernelNotRead, "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_shuts_down_when_its_power_button_is_pressed() {
    shut_down("power-button", false);
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_with_hotplug_shuts_down_when_its_power_button_is_pressed() {
    // On aarch64, the power button is another device in this case.
    shut_down("acpi-power-button", true);
}

/// Shuts down a guest with or without hotplug, and writes its output to a file with this name.
fn shut_down(name: &str, hotplug: bool) {
    let file = ScratchFile::new(name);
    let output = file.path();
    let mut spec = endless(output);
    spec.lifecycle.hotplug = hotplug;
    let script = "exec 3</dev/input/event0; echo READY; \
                  busybox head -c 1 <&3 >/dev/null; busybox poweroff -f";
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{script}\""));
    let mut vm = Vm::new(spec, None).unwrap();
    let error = vm.act(Action::ShutDown).unwrap_err();
    assert_eq!(error.code(), ErrorCode::StateNotAllowed, "{error}");
    vm.act(Action::Start).unwrap();
    // The guest has no driver for the power button yet, so this has no effect.
    vm.act(Action::ShutDown).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !fs::read_to_string(output).unwrap().contains("\nREADY") {
        assert!(Instant::now() < deadline, "the guest does not start");
        thread::sleep(Duration::from_millis(1));
    }
    vm.take_events();
    assert_eq!(vm.state(), VmState::Running);

    vm.act(Action::Pause).unwrap();
    vm.act(Action::ShutDown).unwrap_err();
    vm.act(Action::Resume).unwrap();
    vm.act(Action::ShutDown).unwrap();
    wait_for_end(&mut vm);
    assert_eq!(vm.stop_cause().unwrap().reason, StopReason::PoweredOff);
    vm.act(Action::ShutDown).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn the_reason_of_a_stop_is_reported() {
    stop_for_each_reason(false);
}

#[test]
#[ignore = "needs a lab host"]
fn the_reason_of_a_stop_with_hotplug_is_reported() {
    // On aarch64, this guest finds the devices for this purpose through ACPI.
    stop_for_each_reason(true);
}

/// Stops guests with or without hotplug in all possible ways.
fn stop_for_each_reason(hotplug: bool) {
    let shell = |ways, command| format!("{ways} init=/bin/sh -- -c \"busybox {command} -f\"");
    let no_init = |ways| format!("{ways} panic=-1 init=/nowhere");
    let (crashed, shut_down) = (StopReason::Crashed, ErrorCode::GuestShutDown);
    let panicked = ErrorCode::GuestPanicked;
    let mut cases = vec![
        (shell("", "poweroff"), StopReason::PoweredOff, None),
        (shell("reboot=k", "reboot"), StopReason::Rebooted, None),
        (shell("", "reboot"), StopReason::Rebooted, None),
        // Without an init, the kernel panics.
        (no_init("reboot=k"), crashed, Some(panicked)),
    ];
    // On x86-64, Linux can restart through a triple fault.
    if cfg!(target_arch = "x86_64") {
        cases.extend([
            (shell("reboot=t", "reboot"), crashed, Some(shut_down)),
            // Linux jumps to the reset vector.
            (shell("reboot=b", "reboot"), StopReason::Rebooted, None),
            (no_init("reboot=t"), crashed, Some(panicked)),
        ]);
    }
    for (arguments, reason, code) in cases {
        let mut spec = spec_with_root();
        spec.boot.arguments = Some(format!("root=/dev/vda ro {arguments}"));
        spec.lifecycle.hotplug = hotplug;
        let mut vm = Vm::new(spec, None).unwrap();
        vm.act(Action::Start).unwrap();
        wait_for_end(&mut vm);
        let stop = vm.stop_cause().unwrap();
        assert_eq!(stop.reason, reason, "{arguments}");
        let found = stop.error.as_ref().map(MachineError::code);
        assert_eq!(found, code, "{arguments}: {stop:?}");
    }
}

/// Counts the starts of the guest on a disk, prints the number, and ends: first with a reboot, then
/// with a crash, and then with a power-off.
const COUNT_STARTS: &str = "busybox mount -t proc proc /proc; busybox mount -t sysfs sys /sys; \
    read count </dev/vdb; count=$((count + 1)); echo $count | dd of=/dev/vdb conv=fsync,sync 2>/dev/null; \
    echo START $count WITH $(busybox nproc) CPUS AND $(ls /sys/bus/virtio/devices | busybox wc -l) DEVICES; \
    busybox head -c 100000000 /dev/zero >/dev/null; \
    case $count in 1) busybox reboot -f;; 2) echo c >/proc/sysrq-trigger;; esac; busybox poweroff -f";

/// Returns a guest that counts its starts, and prints to a file.
fn counting(output: &Path, disk: &Path) -> VmSpec {
    fs::write(disk, format!("{:<1024}", "0\n")).unwrap();
    let mut spec = endless(output);
    spec.cpu.count = 2;
    spec.disks.push(DiskSpec::new(disk));
    spec.boot.arguments = Some("console=ttyS0 root=/dev/vda ro reboot=k panic=-1".to_owned());
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{COUNT_STARTS}\""));
    spec
}

/// Checks the number of starts, and that the output of each start is complete.
fn assert_starts(output: &Path, count: usize) {
    let output = fs::read_to_string(output).unwrap();
    let starts: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("START"))
        .collect();
    let expected: Vec<_> = (1..=count)
        .map(|count| format!("START {count} WITH 2 CPUS AND 3 DEVICES"))
        .collect();
    assert_eq!(starts, expected, "{output}");
}

/// The events between the creation and the first start of a VM.
#[derive(Clone, Copy, Debug)]
enum BeforeStart {
    /// The VM is started immediately, which completes the deferred work.
    Nothing,
    /// The deferred work is completed before the start.
    Prepared,
    /// The VM is killed before the deferred work is completed.
    Killed,
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_with_deferred_work_starts() {
    for before in [
        BeforeStart::Nothing,
        BeforeStart::Prepared,
        BeforeStart::Killed,
    ] {
        let (output, disk) = (
            ScratchFile::new(&format!("deferred-{before:?}")),
            ScratchFile::new(&format!("deferred-{before:?}-disk")),
        );
        let mut groundwork = Groundwork::ahead().unwrap();
        groundwork.complete(Urgency::Idle).unwrap();
        let provisions = Provisions {
            groundwork: Some(groundwork),
            ..Provisions::default()
        };
        let mut vm = Vm::new(counting(output.path(), disk.path()), provisions).unwrap();
        match before {
            BeforeStart::Nothing => {}
            BeforeStart::Prepared => vm.prepare_to_run().unwrap(),
            BeforeStart::Killed => vm.kill(),
        }
        vm.act(Action::Start).unwrap();
        wait_for_end(&mut vm);
        assert_eq!(vm.stop_cause().unwrap().reason, StopReason::Rebooted);
        assert_starts(output.path(), 1);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_stopped_vm_can_be_started_again() {
    let (output, disk) = (ScratchFile::new("again"), ScratchFile::new("again-disk"));
    let spec = counting(output.path(), disk.path());
    let mut vm = Vm::new(spec, None).unwrap();
    // The VM has never run.
    vm.kill();
    for (count, reason) in [
        (1, StopReason::Rebooted),
        (2, StopReason::Crashed),
        (3, StopReason::PoweredOff),
        (4, StopReason::PoweredOff),
    ] {
        vm.act(Action::Start).unwrap();
        assert!(vm.stop_cause().is_none());
        wait_for_end(&mut vm);
        assert_eq!(vm.stop_cause().unwrap().reason, reason);
        assert_starts(output.path(), count);
    }
    // The guest is killed at an arbitrary point.
    for delay_ms in [0, 1, 5, 20, 80] {
        vm.act(Action::Start).unwrap();
        thread::sleep(Duration::from_millis(delay_ms));
        vm.kill();
        assert_eq!(vm.stop_cause().unwrap().reason, StopReason::Killed);
    }
    vm.act(Action::Start).unwrap();
    wait_for_end(&mut vm);
    assert_eq!(vm.stop_cause().unwrap().reason, StopReason::PoweredOff);
    assert_eq!(vm.reboot_count(), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_continues_after_a_reboot_of_its_guest() {
    let (output, disk) = (ScratchFile::new("reboot"), ScratchFile::new("reboot-disk"));
    let mut spec = counting(output.path(), disk.path());
    spec.lifecycle.on_reboot = OnReboot::Restart;
    spec.lifecycle.on_stop = Some(OnStop::Exit);
    let mut vm = Vm::new(spec, None).unwrap();
    let (mut client, stream) = UnixStream::pair().unwrap();
    stream.set_nonblocking(true).unwrap();
    let (greeting, input) = (Vec::new(), Vec::new());
    vm.attach_console(ConsoleClient {
        stream,
        greeting,
        input,
    })
    .unwrap();
    let reading = thread::spawn(move || {
        let mut seen = String::new();
        client.read_to_string(&mut seen).unwrap();
        seen
    });
    vm.act(Action::Start).unwrap();
    wait_for_end(&mut vm);
    // The client was attached the whole time.
    let seen = reading.join().unwrap();
    assert_eq!(seen.matches("\nSTART").count(), 3, "{seen}");
    let stop = vm.stop_cause().unwrap();
    assert_eq!(stop.reason, StopReason::PoweredOff, "{stop:?}");
    assert_eq!(vm.reboot_count(), 2);
    assert_starts(output.path(), 3);
    // The spec requires that the process ends, so the VM keeps no resources.
    let error = vm.act(Action::Start).unwrap_err();
    assert_eq!(error.code(), ErrorCode::StateNotAllowed, "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_planned_vm_is_assembled_later() {
    let file = ScratchFile::new("planned");
    let output = file.path();
    let mut vm = Vm::plan(endless(output), None).unwrap();
    assert_eq!(vm.state(), VmState::Created);
    let size_of_disk = ByteSize::from_bytes(fs::metadata(lab_root_disk()).unwrap().len());
    let sizes = |vm: &Vm| -> Vec<_> {
        let disks = vm.disk_sizes();
        disks.map(|(id, size)| (id.to_owned(), size)).collect()
    };
    let expected = (
        vec![("disk0".to_owned(), size_of_disk)],
        vm.spec().memory.size,
        1,
    );
    assert_eq!((sizes(&vm), vm.memory_size(), vm.vcpu_count()), expected);
    let spec = vm.spec().clone();

    vm.prepare_to_run().unwrap();
    assert_eq!(vm.state(), VmState::Created);
    assert_eq!((sizes(&vm), vm.memory_size(), vm.vcpu_count()), expected);
    assert_eq!(*vm.spec(), spec);
    vm.act(Action::Start).unwrap();
    wait_for_more(output, 0);
    vm.kill();
    // macOS allows only one VM in a process.
    drop(vm);

    // A start does not require the preparation.
    let length = fs::metadata(output).unwrap().len();
    let mut vm = Vm::plan(endless(output), None).unwrap();
    vm.act(Action::Start).unwrap();
    wait_for_more(output, length);
    vm.kill();
    drop(vm);

    // An invalid kernel is detected before the assembly.
    let mut spec = endless(output);
    spec.boot.kernel = Some(output.to_owned());
    assert_eq!(
        Vm::plan(spec, None).unwrap_err().code(),
        ErrorCode::KernelNotSupported
    );

    // So is a device without a free PCI slot.
    let mut spec = endless(output);
    let disk = spec.disks[0].clone();
    spec.disks.resize(32, disk);
    let error = Vm::plan(spec, None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidValue, "{error}");
}
