//! Snapshots of guests at a panic of their kernel.

use std::fs;
use std::io::pipe;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_snapshot::DiskContents;
use kiln_spec::{DiskSpec, MemoryLoad, OnPanic, OnReboot, VmSpec};
use kiln_vmm::{Action, PanicSaves, SavedVm, StopReason, Vm, VmState};
use rustix::process::getpid;

use crate::dumps::dump as write_dump;
use crate::forks::{Console, child, confine, counting_spec, end, uses};
use crate::overlays::empty_disk;
use crate::own_process::{fork, has_run_alone};
use crate::panics::{spec_with_panic, take_dump, wait_for_panic, wait_for_state};
use crate::running_snapshots::Filled;
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, outcome, restore};
use crate::vsock::ask;

/// Returns the spec of a guest whose kernel panics, with a snapshot in this directory.
fn spec_with_snapshot(output: &Path, timeout: i32, directory: &Directory) -> VmSpec {
    let mut spec = spec_with_panic(output, timeout);
    spec.lifecycle.panic_snapshot = Some(directory.0.clone());
    spec
}

/// Returns the content of the state file of a complete snapshot in this directory.
fn state_of(directory: &Directory) -> Vec<u8> {
    SavedVm::open(&directory.0).unwrap();
    fs::read(directory.0.join("state")).unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn a_panicked_guest_can_be_restored_and_examined() {
    let [output, dump] = ["saved-panic", "saved-panic-dump"].map(ScratchFile::new);
    let base = empty_disk("saved-panic-base");
    let overlays = Directory::new("saved-panic-overlays");
    let directory = Directory::unmade("panic-snapshot");
    let mut spec = spec_with_snapshot(output.path(), 0, &directory);
    let mut scratch = DiskSpec::new(base.path());
    scratch.temporary_overlay = Some(overlays.0.clone());
    spec.disks.push(scratch);
    let mut vm = Vm::new(spec.clone(), None).unwrap();
    let mode = fs::metadata(&directory.0).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    // No other VM can use the same directory.
    let error = Vm::new(spec.clone(), None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::PanicSnapshotNotOpened);

    vm.act(Action::Start).unwrap();
    wait_for_panic(&mut vm);
    assert_eq!(vm.state(), VmState::Paused);
    wait_for_state(&mut vm, VmState::Running);
    assert!(vm.has_panicked());
    // No client has requested this snapshot.
    assert!(vm.take_snapshot_outcome().is_none());
    vm.kill();
    drop(vm);

    let state = state_of(&directory);
    let saved = SavedVm::open(&directory.0).unwrap();
    let disks = &saved.description().disks;
    assert_eq!(disks.len(), 1);
    assert_eq!(disks[0].contents, DiskContents::Full);
    // The restored VM does not need the directory.
    assert_eq!(saved.spec().lifecycle.panic_snapshot, None);
    let mut restored = restore(&directory, MemoryLoad::Lazy);
    assert!(restored.has_panicked());
    write_dump(&mut restored, dump.path());
    take_dump(dump.path());
    restored.kill();

    // Another VM starts with the same directory, and does not replace the snapshot.
    let mut second = Vm::new(spec, None).unwrap();
    second.act(Action::Start).unwrap();
    wait_for_panic(&mut second);
    assert_eq!(second.state(), VmState::Running);
    second.kill();
    assert_eq!(state_of(&directory), state);
}

#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_precedes_the_stop_of_the_vm() {
    let cases = [
        (0, OnPanic::Stop),
        (-1, OnPanic::Continue),
        (-1, OnPanic::Stop),
    ];
    for (timeout, on_panic) in cases {
        let output = ScratchFile::new("stopped-saved-panic");
        let directory = Directory::new("stop-snapshot");
        let mut spec = spec_with_snapshot(output.path(), timeout, &directory);
        spec.lifecycle.on_panic = on_panic;
        let mut vm = Vm::new(spec, None).unwrap();
        let mut first = None;
        // The VM starts again, and keeps the snapshot of the first panic.
        for _ in 0..2 {
            vm.act(Action::Start).unwrap();
            wait_for_panic(&mut vm);
            wait_for_state(&mut vm, VmState::Stopped);
            let reason = vm.stop_cause().unwrap().reason;
            assert_eq!(reason, StopReason::Crashed, "{timeout} {on_panic:?}");
            let state = state_of(&directory);
            assert_eq!(*first.get_or_insert_with(|| state.clone()), state);
        }
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_killed_vm_saves_the_next_panic() {
    let output = ScratchFile::new("killed-saved-panic");
    let directory = Directory::new("killed-snapshot");
    let mut spec = spec_with_snapshot(output.path(), 0, &directory);
    spec.lifecycle.on_reboot = OnReboot::Restart;
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    wait_for_panic(&mut vm);
    vm.kill();
    assert_eq!(vm.stop_cause().unwrap().reason, StopReason::Killed);
    // The first snapshot is incomplete, unless it was complete before the kill.
    vm.act(Action::Start).unwrap();
    wait_for_panic(&mut vm);
    wait_for_state(&mut vm, VmState::Running);
    state_of(&directory);
    vm.kill();
}

/// A file system in memory, which is unmounted on drop.
pub(crate) struct SmallFileSystem(pub(crate) Directory);

impl SmallFileSystem {
    /// Mounts a file system of this size.
    pub(crate) fn new(name: &str, size: &str) -> Self {
        let mounted = Self(Directory::new(name));
        mounted.mount(&["-t", "tmpfs", "-o", &format!("size={size}"), "tmpfs"]);
        mounted
    }

    /// Changes the size.
    pub(crate) fn resize(&self, size: &str) {
        self.mount(&["-o", &format!("remount,size={size}")]);
    }

    /// Runs `mount` with these arguments and the directory.
    fn mount(&self, arguments: &[&str]) {
        let mut command = Command::new("mount");
        let status = command.args(arguments).arg(&self.0.0).status().unwrap();
        assert!(status.success(), "{command:?}");
    }
}

impl Drop for SmallFileSystem {
    fn drop(&mut self) {
        let _ = Command::new("umount").arg("--lazy").arg(&self.0.0).status();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_that_fills_the_disk_is_removed() {
    let output = ScratchFile::new("full-disk-panic");
    let full = SmallFileSystem::new("full-disk", "4m");
    let directory = Directory(full.0.0.join("snapshot"));
    let mut spec = spec_with_snapshot(output.path(), 0, &directory);
    spec.lifecycle.on_panic = OnPanic::Stop;
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    wait_for_panic(&mut vm);
    // The reaction to the panic is the same as without the error.
    wait_for_state(&mut vm, VmState::Stopped);
    assert_eq!(vm.stop_cause().unwrap().reason, StopReason::Crashed);
    for file in fs::read_dir(&directory.0).unwrap() {
        assert_eq!(file.unwrap().metadata().unwrap().len(), 0);
    }
    let mut saves = PanicSaves {
        failed: 1,
        ..PanicSaves::default()
    };
    assert_eq!(vm.panic_saves(), saves);

    // The next panic is saved.
    full.resize("512m");
    vm.act(Action::Start).unwrap();
    wait_for_panic(&mut vm);
    wait_for_state(&mut vm, VmState::Stopped);
    state_of(&directory);
    saves.completed = 1;
    assert_eq!(vm.panic_saves(), saves);
}

#[test]
#[ignore = "needs a lab host"]
fn a_panic_during_the_copy_of_the_disks_is_saved_afterwards() {
    let directory = Directory::on_storage("panic-during-copy");
    let mut filled = Filled::with("panic-copy", |spec| {
        spec.lifecycle.panic_snapshot = Some(directory.0.clone());
    });
    let saved = filled.begin("panic-copy-snapshot", None);
    // The connection can end before the response.
    let panic = "(busybox usleep 20000; echo c >/proc/sysrq-trigger) >/dev/null 2>&1 &";
    ask(&filled.socket, panic);
    // On a host with fast storage, the copy can be complete before the panic.
    outcome(&mut filled.vm).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while filled.vm.reboot_count() == 0 {
        assert!(Instant::now() < deadline, "no reboot");
        thread::sleep(Duration::from_millis(1));
        filled.vm.take_events();
    }
    assert_eq!(filled.vm.state(), VmState::Running);
    assert_ne!(state_of(&saved), state_of(&directory));
}

#[test]
#[ignore = "needs a lab host"]
fn a_child_does_not_write_to_the_snapshot_of_its_parent() {
    if has_run_alone() {
        return;
    }
    let directory = Directory::new("forked-panic");
    let name = directory.0.to_str().unwrap().to_owned();
    let (mut console, files) = Console::new();
    let mut spec = counting_spec();
    spec.lifecycle.panic_snapshot = Some(directory.0.clone());
    let mut vm = Vm::new(spec, Some(files)).unwrap();
    let (end_reader, end_writer) = pipe().unwrap();
    let (mut of_child, child_files) = Console::new();
    vm.act(Action::Start).unwrap();
    console.after("COUNT ");
    let (children, vm) = thread::spawn(move || {
        confine(&vm);
        let children = vec![child("child", child_files, end_reader.into())];
        let forked = fork(&mut vm, children, Vec::new()).unwrap();
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (children, vm)
    })
    .join()
    .unwrap();
    of_child.after("COUNT ");
    assert_eq!(uses(children[0], &name), (0, 0));
    // The parent keeps the files open for its own panic.
    assert_ne!(uses(getpid(), &name).0, 0);
    assert!(vm.spec().lifecycle.panic_snapshot.is_some());
    end(children, end_writer);
}
