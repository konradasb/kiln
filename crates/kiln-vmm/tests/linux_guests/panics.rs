//! Panics of the guest kernel that do not reset the machine.

use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, thread};

use kiln_error_codes::ErrorCode;
use kiln_spec::{MemoryLoad, OnPanic, OnReboot, SerialOutput, VmSpec};
use kiln_vmm::{Action, PanicSaves, StopReason, Vm, VmState};

use crate::dumps::CoreFile;
use crate::machine::spec_with_root;
use crate::scratch_file::ScratchFile;
use crate::snapshots::{restore, save_paused};

/// The time limit for the boot of a guest.
const DEADLINE: Duration = Duration::from_secs(60);

/// Returns the spec of a guest without an init program, whose kernel panics. With the timeout 0 the
/// kernel then halts, and with a negative timeout it resets the machine at once.
pub(crate) fn spec_with_panic(output: &Path, timeout: i32) -> VmSpec {
    let mut spec = spec_with_root();
    let arguments =
        format!("console=ttyS0 reboot=k root=/dev/vda ro panic={timeout} init=/nowhere");
    spec.boot.arguments = Some(arguments);
    spec.serial.output = SerialOutput::File;
    spec.serial.path = Some(output.to_owned());
    spec
}

/// Starts a guest without an init program. Its kernel panics, and then halts.
fn start(output: &Path, on_panic: OnPanic) -> Vm {
    let mut spec = spec_with_panic(output, 0);
    spec.lifecycle.on_panic = on_panic;
    spec.lifecycle.on_reboot = OnReboot::Restart;
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    vm
}

/// Waits until the VM reports the panic.
pub(crate) fn wait_for_panic(vm: &mut Vm) {
    let deadline = Instant::now() + DEADLINE;
    while !vm.take_panic() {
        assert!(Instant::now() < deadline, "no panic is reported");
        thread::sleep(Duration::from_millis(1));
        vm.take_events();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_halted_guest_has_panicked_also_after_a_restore() {
    let output = ScratchFile::new("halted");
    let mut vm = start(output.path(), OnPanic::Continue);
    assert!(!vm.has_panicked());
    wait_for_panic(&mut vm);
    assert_eq!(vm.state(), VmState::Running);
    assert!(vm.has_panicked());
    assert_eq!(vm.panic_count(), 1);
    vm.act(Action::Pause).unwrap();
    let directory = save_paused(&mut vm, "halted-vm");
    vm.kill();
    assert!(!vm.has_panicked());
    drop(vm);

    // The panic is not new.
    let mut restored = restore(&directory, MemoryLoad::Lazy);
    restored.act(Action::Resume).unwrap();
    restored.take_events();
    assert!(restored.has_panicked());
    assert!(!restored.take_panic());
    assert_eq!(restored.panic_count(), 0);
    restored.kill();
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_can_stop_at_a_panic() {
    let output = ScratchFile::new("stop-at-panic");
    let mut vm = start(output.path(), OnPanic::Stop);
    wait_for_panic(&mut vm);
    let stop = vm.stop_cause().unwrap();
    assert_eq!(stop.reason, StopReason::Crashed);
    let error = stop.error.as_ref().unwrap();
    assert_eq!(error.code(), ErrorCode::GuestPanicked);
    // The kernel prints the cause before it reports the panic.
    let output = fs::read_to_string(output.path()).unwrap();
    assert!(output.contains("Kernel panic - not syncing"), "{output}");
    // The VM can be started again.
    vm.act(Action::Start).unwrap();
    wait_for_panic(&mut vm);
    assert_eq!(vm.state(), VmState::Stopped);
    assert_eq!(vm.panic_count(), 2);
    assert_eq!(vm.panic_saves(), PanicSaves::default());
}

/// Checks that this file has the complete dump of a kernel after its panic, and empties the file.
pub(crate) fn take_dump(path: &Path) {
    let core = CoreFile(fs::read(path).unwrap());
    let (kernel, counters) = core.notes();
    assert!(kernel.is_some());
    assert_eq!(counters.len(), 1);
    let message = b"Kernel panic - not syncing";
    let mut pages = core.pages().into_values();
    assert!(pages.any(|page| page.windows(message.len()).any(|text| text == message)));
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(0)
        .unwrap();
}

/// Waits until the VM is in this state after its dump.
pub(crate) fn wait_for_state(vm: &mut Vm, state: VmState) {
    let deadline = Instant::now() + DEADLINE;
    while vm.state() != state {
        assert!(Instant::now() < deadline, "the VM is {:?}", vm.state());
        thread::sleep(Duration::from_millis(1));
        vm.take_events();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_panic_leaves_a_crash_dump() {
    let [output, dump] = ["dumped-panic", "panic-dump"].map(ScratchFile::new);
    fs::write(dump.path(), "the previous dump").unwrap();
    let mut spec = spec_with_panic(output.path(), 0);
    spec.lifecycle.panic_dump = Some(dump.path().to_owned());
    let mut vm = Vm::new(spec.clone(), None).unwrap();
    // The previous dump remains until a panic, and no other VM can write to the file.
    assert_eq!(fs::read(dump.path()).unwrap(), b"the previous dump");
    let error = Vm::new(spec, None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::PanicDumpNotOpened);
    vm.act(Action::Start).unwrap();
    wait_for_panic(&mut vm);
    assert_eq!(vm.state(), VmState::Paused);
    wait_for_state(&mut vm, VmState::Running);
    assert!(vm.has_panicked());
    assert!(vm.take_snapshot_outcome().is_none());
    take_dump(dump.path());
    vm.kill();
}

#[test]
#[ignore = "needs a lab host"]
fn a_crash_dump_precedes_the_stop_of_the_vm() {
    let cases = [
        (0, OnPanic::Stop),
        (-1, OnPanic::Continue),
        (-1, OnPanic::Stop),
    ];
    for (timeout, on_panic) in cases {
        let [output, dump] = ["stopped-panic", "stop-dump"].map(ScratchFile::new);
        let mut spec = spec_with_panic(output.path(), timeout);
        spec.lifecycle.panic_dump = Some(dump.path().to_owned());
        spec.lifecycle.on_panic = on_panic;
        let mut vm = Vm::new(spec, None).unwrap();
        // The file remains usable after a stop.
        for _ in 0..2 {
            vm.act(Action::Start).unwrap();
            wait_for_panic(&mut vm);
            wait_for_state(&mut vm, VmState::Stopped);
            let stop = vm.stop_cause().unwrap();
            assert_eq!(stop.reason, StopReason::Crashed, "{timeout} {on_panic:?}");
            take_dump(dump.path());
        }
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_reboots_after_its_crash_dump() {
    let [output, dump] = ["rebooted-panic", "reboot-dump"].map(ScratchFile::new);
    let mut spec = spec_with_panic(output.path(), -1);
    spec.lifecycle.panic_dump = Some(dump.path().to_owned());
    spec.lifecycle.on_reboot = OnReboot::Restart;
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    let deadline = Instant::now() + DEADLINE;
    while vm.reboot_count() < 2 {
        assert!(Instant::now() < deadline, "the guest does not reboot");
        thread::sleep(Duration::from_millis(1));
        vm.take_events();
    }
    assert!(vm.panic_count() >= vm.reboot_count());
    vm.kill();
}

#[test]
#[ignore = "needs a lab host"]
fn a_kill_cancels_the_crash_dump() {
    let [output, dump] = ["killed-panic", "killed-dump"].map(ScratchFile::new);
    let mut spec = spec_with_panic(output.path(), 0);
    spec.lifecycle.panic_dump = Some(dump.path().to_owned());
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    wait_for_panic(&mut vm);
    vm.kill();
    assert_eq!(vm.stop_cause().unwrap().reason, StopReason::Killed);
    // On a fast host, the dump can be complete before the kill.
    let saves = vm.panic_saves();
    assert_eq!((saves.completed + saves.cancelled, saves.failed), (1, 0));
    drop(vm);
    let content = fs::read(dump.path()).unwrap();
    assert!(content.is_empty() || content.starts_with(b"\x7fELF"));
}
