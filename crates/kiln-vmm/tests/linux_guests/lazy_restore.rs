//! Guests that run before their memory is loaded.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_snapshot::{MEMORY_FILE, STATE_FILE};
use kiln_spec::{DiskSpec, MemoryLoad, SerialOutput, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, HotplugError, StopReason, Vm, VmState};

use crate::hotplug::only_image;
use crate::machine::spec_with_root;
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, outcome, restore, save_paused};
use crate::vsock::ask;

/// The time limit for each step.
pub(crate) const DEADLINE: Duration = Duration::from_secs(60);

/// Prints the checksum of a file in the guest memory.
pub(crate) const SUM: &str = "busybox md5sum /tmp/file";

/// Returns a paused VM with 40 MiB of random data in its memory, and the checksum of the data.
/// Optionally, the guest also writes the data to its second disk.
pub(crate) fn vm_with_file(socket: &Path, disk: &Path) -> (Vm, String) {
    paused_with_file(spec_with_disk(socket, disk), socket)
}

/// Returns the spec of a VM that runs commands, with a second disk.
fn spec_with_disk(socket: &Path, disk: &Path) -> VmSpec {
    let mut spec = spec_with_root();
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.disks.push(DiskSpec::new(disk));
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.to_owned()),
        ..VsockSpec::default()
    });
    spec
}

/// Does the same for a spec of a VM that runs commands.
pub(crate) fn paused_with_file(mut spec: VmSpec, socket: &Path) -> (Vm, String) {
    spec.cpu.count = 2;
    spec.memory.size = ByteSize::from_mib(256);
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    ask(
        socket,
        "busybox dd if=/dev/urandom of=/tmp/file bs=1M count=40 2>/dev/null",
    );
    let sum = ask(socket, SUM);
    assert!(sum.ends_with("  /tmp/file\n\nexit 0\n"), "{sum}");
    vm.act(Action::Pause).unwrap();
    (vm, sum)
}

/// Returns the number of different bytes in two snapshots for each page that differs.
fn changes(one: &Directory, other: &Directory) -> BTreeMap<usize, usize> {
    let memory = |directory: &Directory| fs::read(directory.0.join(MEMORY_FILE)).unwrap();
    let (one, other) = (memory(one), memory(other));
    assert_eq!(one.len(), other.len());
    let pages = one.chunks(4096).zip(other.chunks(4096)).enumerate();
    let counts = pages.map(|(number, (one, other))| {
        let bytes = one.iter().zip(other);
        (number, bytes.filter(|(one, other)| one != other).count())
    });
    counts.filter(|(_, count)| *count > 0).collect()
}

/// Truncates the memory in a snapshot.
fn cut_off(directory: &Directory) {
    let path = directory.0.join(MEMORY_FILE);
    let memory = OpenOptions::new().write(true).open(path);
    memory.unwrap().set_len(0).unwrap();
}

/// Truncates the memory in a snapshot, and reads the file in the guest, most of which is still
/// missing.
fn want_what_is_cut_off(directory: &Directory, socket: &Path) {
    cut_off(directory);
    let socket = socket.to_owned();
    // The VM stops without a response, so the test does not wait for one.
    thread::spawn(move || ask(&socket, SUM));
}

/// Waits until a VM has stopped. Returns the elapsed time.
pub(crate) fn wait_until_stopped(vm: &mut Vm) -> Duration {
    let started = Instant::now();
    while vm.state() != VmState::Stopped {
        assert!(started.elapsed() < DEADLINE, "the VM does not stop");
        thread::sleep(Duration::from_millis(1));
        vm.take_events();
    }
    started.elapsed()
}

#[test]
#[ignore = "needs a lab host"]
fn a_lazily_restored_guest_is_complete_and_can_be_saved() {
    let (socket, disk) = (
        ScratchFile::new("lazy-socket"),
        ScratchFile::new("lazy-disk"),
    );
    fs::write(disk.path(), vec![0; 40 << 20]).unwrap();
    let (mut vm, sum) = vm_with_file(socket.path(), disk.path());
    let first = save_paused(&mut vm, "lazy-first");
    drop(vm);

    // The VM is saved while most of the memory is missing, before and after the guest has run.
    let mut vm = restore(&first, MemoryLoad::Lazy);
    let second = save_paused(&mut vm, "lazy-second");
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(socket.path(), SUM), sum);
    drop(vm);
    // Unless the VM was saved earlier, vsock writes the reset of its connections to one page. On
    // x86-64, KVM writes the time to another page. On aarch64, KVM writes the pending interrupts of
    // each vCPU to a table.
    let expected = if cfg!(target_arch = "aarch64") { 3 } else { 2 };
    let changes = changes(&first, &second);
    println!("changed bytes by page: {changes:x?}");
    assert!(changes.len() <= expected);
    assert!(changes.values().all(|count| *count <= 16));

    // A device is the first user of most of the memory.
    for directory in [&first, &second] {
        let mut vm = restore(directory, MemoryLoad::Lazy);
        vm.act(Action::Resume).unwrap();
        let copy = "busybox dd if=/tmp/file of=/dev/vdb bs=1M oflag=direct 2>/dev/null; \
            busybox md5sum </dev/vdb";
        let copied = ask(socket.path(), copy);
        assert_eq!(copied.split(' ').next(), sum.split(' ').next());
        vm.kill();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_with_missing_memory_can_be_killed_and_started_again() {
    let (socket, disk) = (
        ScratchFile::new("ended-socket"),
        ScratchFile::new("ended-disk"),
    );
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, _) = vm_with_file(socket.path(), disk.path());
    let saved = save_paused(&mut vm, "lazy-ended");
    drop(vm);
    for _ in 0..5 {
        // The guest is killed during this command.
        let mut vm = restore(&saved, MemoryLoad::Lazy);
        vm.act(Action::Resume).unwrap();
        thread::sleep(Duration::from_millis(2));
        vm.kill();
        assert_eq!(vm.stop_cause().unwrap().reason, StopReason::Killed);
        vm.act(Action::Start).unwrap();
        let file = ask(socket.path(), "ls /tmp/file");
        assert!(file.ends_with("exit 1\n"), "it did not boot: {file}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_truncated_snapshot_stops_the_vm() {
    let (socket, disk) = (
        ScratchFile::new("lost-socket"),
        ScratchFile::new("lost-disk"),
    );
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, _) = vm_with_file(socket.path(), disk.path());
    let saved = save_paused(&mut vm, "lazy-lost");
    drop(vm);
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    want_what_is_cut_off(&saved, socket.path());
    let time = wait_until_stopped(&mut vm);
    println!("ended after {time:?}");
    // No vCPU was blocked.
    assert!(time < Duration::from_secs(2), "{time:?}");
    let stop = vm.stop_cause().unwrap();
    assert_eq!(stop.reason, StopReason::Failed);
    let error = stop.error.as_ref().unwrap();
    assert_eq!(error.code(), ErrorCode::SnapshotNotRead, "{error}");
    // A boot does not need the snapshot.
    vm.act(Action::Start).unwrap();
    assert!(ask(socket.path(), "echo booted").starts_with("booted"));
}

/// Neither a vCPU nor a device needs the missing part of the file.
#[test]
#[ignore = "needs a lab host"]
fn a_truncated_snapshot_stops_an_idle_vm() {
    let (socket, disk) = (
        ScratchFile::new("idle-socket"),
        ScratchFile::new("idle-disk"),
    );
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, _) = vm_with_file(socket.path(), disk.path());
    let saved = save_paused(&mut vm, "lazy-idle");
    drop(vm);
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    let memory = OpenOptions::new()
        .write(true)
        .open(saved.0.join(MEMORY_FILE));
    let memory = memory.unwrap();
    let size = memory.metadata().unwrap().len();
    memory.set_len(size - 1).unwrap();
    wait_until_stopped(&mut vm);
    let error = vm.stop_cause().unwrap().error.as_ref().unwrap();
    assert_eq!(error.code(), ErrorCode::SnapshotNotRead, "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_paused_vm_with_lost_memory_cannot_resume() {
    let (socket, disk) = (
        ScratchFile::new("stuck-socket"),
        ScratchFile::new("stuck-disk"),
    );
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, _) = vm_with_file(socket.path(), disk.path());
    let saved = save_paused(&mut vm, "lazy-stuck");
    drop(vm);
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    want_what_is_cut_off(&saved, socket.path());
    thread::sleep(Duration::from_millis(500));
    // The client has not processed the events yet. The pause succeeds, although a vCPU waits for
    // memory.
    vm.act(Action::Pause).unwrap();
    let error = vm.act(Action::Resume).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotNotRead, "{error}");
    assert_eq!(vm.state(), VmState::Stopped);
    // A boot does not need the snapshot.
    vm.act(Action::Start).unwrap();
    assert!(ask(socket.path(), "echo booted").starts_with("booted"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_that_finds_a_loss_during_hotplug_can_be_started_again() {
    let [socket, disk, added] =
        ["socket", "disk", "added"].map(|kind| ScratchFile::new(&format!("plugged-{kind}")));
    for disk in [&disk, &added] {
        fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    }
    let mut spec = spec_with_disk(socket.path(), disk.path());
    spec.lifecycle.hotplug = true;
    let (mut vm, _) = paused_with_file(spec, socket.path());
    let saved = save_paused(&mut vm, "lazy-plugged");
    drop(vm);
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    want_what_is_cut_off(&saved, socket.path());
    thread::sleep(Duration::from_millis(500));
    // The client has not processed the events yet, so the VM learns of the loss when it resumes the
    // vCPUs after the short pause for the new disk.
    let file = File::options().read(true).write(true).open(added.path());
    let spec = DiskSpec::new(added.path());
    let added = vm.add_disk(spec, only_image(file.unwrap()));
    assert!(matches!(added, Err(HotplugError::Ended)), "{added:?}");
    assert_eq!(vm.state(), VmState::Stopped);
    let error = vm.stop_cause().unwrap().error.as_ref().unwrap();
    assert_eq!(error.code(), ErrorCode::SnapshotNotRead, "{error}");
    // A boot does not need the snapshot.
    vm.act(Action::Start).unwrap();
    assert!(ask(socket.path(), "echo booted").starts_with("booted"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_with_lost_memory_cannot_be_saved() {
    let (socket, disk) = (
        ScratchFile::new("unsaved-socket"),
        ScratchFile::new("unsaved-disk"),
    );
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, _) = vm_with_file(socket.path(), disk.path());
    let saved = save_paused(&mut vm, "lazy-unsaved");
    drop(vm);
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    cut_off(&saved);
    let second = Directory::new("lazy-unsaved-again");
    let started = Instant::now();
    let result = vm
        .save(second.files())
        .and_then(|()| outcome(&mut vm).map(drop));
    println!("{}", result.unwrap_err());
    assert!(started.elapsed() < Duration::from_secs(2));
    // The state file completes a snapshot, so without it there is none.
    let state = fs::metadata(second.0.join(STATE_FILE)).unwrap();
    assert_eq!(state.len(), 0);
}
