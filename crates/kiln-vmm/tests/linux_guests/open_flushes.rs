//! Forks, snapshots and removals of disks on storage that does not respond.

use std::io::pipe;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use kiln_confinement::ThreadKind;
use kiln_error_codes::ErrorCode;
use kiln_spec::DiskSpec;
use kiln_units::ByteSize;
use kiln_vmm::{Action, Child, ChildVsock, NewOverlay, SnapshotError, Vm};
use serde_json::json;

use crate::confined_vm::{ConfinedVm, wait_for};
use crate::copied_overlays::copying;
use crate::forks::{child, confine, end, no_console};
use crate::hotplug::{EJECT, with_overlay};
use crate::migration::{LONG_PAUSE, connection};
use crate::network_block_device::NetworkBlockDevice;
use crate::overlays::{empty_disk, serving, start};
use crate::own_process::{fork, has_run_alone};
use crate::saved_disks::{DISK, change, content, restore, save};
use crate::snapshots::Directory;
use crate::vsock::ask;

/// The size of the block device. It has space for the journal of a file system.
const SIZE: usize = 32 << 20;

/// The time limit for the end of a flush, and for the host.
const DEADLINE: Duration = Duration::from_secs(60);

/// Writes 7 letters to the second disk, and waits for a flush in the background.
pub(crate) const FLUSH: &str = "(echo flushed | busybox dd of=/dev/vdb bs=512 conv=fsync,sync; \
    echo ENDED $? >/tmp/end) </dev/null >/dev/null 2>&1 &";

/// The time for the guest to begin the flush.
const START: &str = "sleep 0.3";

/// A mounted file system. A drop unmounts it.
pub(crate) struct Mounted(pub(crate) Directory);

impl Mounted {
    /// Mounts a file system of this size, in bytes, in memory.
    pub(crate) fn in_memory(name: &str, size: usize) -> Self {
        let directory = Directory::new(name);
        run(Command::new("mount")
            .args(["-t", "tmpfs", "-o", &format!("size={size}"), "tmpfs"])
            .arg(&directory.0));
        Self(directory)
    }

    /// Creates and mounts an ext4 file system on a block device.
    pub(crate) fn new(name: &str) -> Self {
        // Nothing may write to the device in the background: a commit of the journal would also
        // block the write of a frozen header.
        let create = [
            "-q",
            "-E",
            "nodiscard,lazy_itable_init=0,lazy_journal_init=0",
        ];
        run(Command::new("mkfs.ext4")
            .args(create)
            .arg(NetworkBlockDevice::path()));
        let directory = Directory::new(name);
        run(Command::new("mount")
            .args(["-o", "commit=300"])
            .arg(NetworkBlockDevice::path())
            .arg(&directory.0));
        Self(directory)
    }

    /// Writes all data of the file system to the device.
    fn sync(&self) {
        run(Command::new("sync").arg("--file-system").arg(&self.0.0));
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        // Linux closes the files of a ring some time after the end of its process.
        let started = Instant::now();
        while !unmount(&self.0.0) {
            if started.elapsed() > DEADLINE {
                eprintln!("cannot unmount {}", self.0.0.display());
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Unmounts a file system. Returns whether the command succeeded.
fn unmount(path: &Path) -> bool {
    let status = Command::new("umount").arg("--quiet").arg(path).status();
    status.is_ok_and(|status| status.success())
}

/// Runs a command that must succeed.
fn run(command: &mut Command) {
    assert!(command.status().unwrap().success(), "{command:?}");
}

/// Starts a VM whose second disk has an overlay in this file system.
pub(crate) fn start_on(mounted: &Mounted, base: &Path, socket: &Path) -> Vm {
    let mut spec = serving(base, &mounted.0.0.join("overlay"), socket);
    spec.memory.size = ByteSize::from_mib(128);
    spec.lifecycle.forkable = true;
    let vm = start(spec);
    change(socket, "earlier");
    mounted.sync();
    vm
}

/// Returns whether the flush of a guest has ended. It must be successful.
pub(crate) fn has_ended(socket: &Path) -> bool {
    let answer = ask(socket, "cat /tmp/end 2>/dev/null; true");
    assert!(
        ["\nexit 0\n", "ENDED 0\n\nexit 0\n"].contains(&&*answer),
        "{answer}"
    );
    answer.starts_with("ENDED")
}

/// Waits until the flush of a guest has ended.
pub(crate) fn wait_for_end(socket: &Path) {
    let deadline = Instant::now() + DEADLINE;
    while !has_ended(socket) {
        assert!(Instant::now() < deadline, "the flush does not end");
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(content(socket), "flushed");
}

#[test]
#[ignore = "needs a lab host"]
fn a_fork_does_not_wait_for_a_flush() {
    if has_run_alone() {
        return;
    }
    let mut storage = NetworkBlockDevice::new();
    let served = storage.serve(SIZE, SIZE);
    let mounted = Mounted::new("open-flush-storage");
    let base = empty_disk("open-flush-base");
    let directory = Directory::new("open-flush");
    let at = |name: &str| directory.0.join(name);
    let mut vm = start_on(&mounted, base.path(), &at("parent"));

    let stuck = served.lock().unwrap();
    ask(&at("parent"), FLUSH);
    ask(&at("parent"), START);
    assert!(!has_ended(&at("parent")));
    let (end_reader, end_writer) = pipe().unwrap();
    let overlay = |name: &str| NewOverlay::create(&at(&format!("{name}.overlay"))).unwrap();
    // The flush is still open during the second fork, and waits for the settler of the first.
    let forks = ["one", "two"].map(|name| {
        let vsock = ChildVsock {
            listener: UnixListener::bind(at(name)).unwrap(),
            path: at(name),
            guest_cid: None,
        };
        (
            name,
            // A confined thread cannot open files.
            no_console(),
            vsock,
            overlay(name),
            overlay(&format!("parent-{name}")),
        )
    });
    let (processes, vm) = thread::spawn(move || {
        confine(&vm);
        let mut processes = Vec::new();
        for (name, console, vsock, of_child, of_parent) in forks {
            let child = Child {
                vsock: Some(vsock),
                overlays: vec![of_child],
                ..child(name, console, end_reader.try_clone().unwrap().into())
            };
            // A device that does not come to rest would fail the fork.
            let forked = fork(&mut vm, vec![child], vec![of_parent]).unwrap();
            processes.extend(forked.children.into_iter().map(Result::unwrap));
            processes.extend(forked.settler);
        }
        (processes, vm)
    })
    .join()
    .unwrap();
    let sockets = ["parent", "one", "two"].map(at);
    for socket in &sockets {
        assert!(!has_ended(socket));
    }
    drop(stuck);
    for socket in &sockets {
        wait_for_end(socket);
    }
    drop(vm);
    end(processes, end_writer);
}

#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_does_not_wait_for_a_flush() {
    let mut storage = NetworkBlockDevice::new();
    let served = storage.serve(SIZE, SIZE);
    let mounted = Mounted::new("saved-flush-storage");
    let base = empty_disk("saved-flush-base");
    let directory = Directory::new("saved-flush");
    let at = |name: &str| directory.0.join(name);
    let mut vm = start_on(&mounted, base.path(), &at("first"));

    let stuck = served.lock().unwrap();
    ask(&at("first"), FLUSH);
    ask(&at("first"), START);
    let (saved, ..) = save(&mut vm, "saved-flush-snapshot", None);
    assert!(!has_ended(&at("first")));
    // The restored guest repeats the flush, on storage that responds.
    let overrides = json!({
        "vsock": { "socket": at("second") },
        "disks": { DISK: { "overlay": at("overlay") } },
    });
    let restored = restore(&saved, &[], overrides).unwrap();
    wait_for_end(&at("second"));
    drop(restored);

    assert!(!has_ended(&at("first")));
    drop(stuck);
    wait_for_end(&at("first"));
    drop(vm);
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_answers_while_the_overlay_of_an_ejected_disk_is_written() {
    /// The time for a response of the control thread, which includes the pause for a removal.
    const SHORT: Duration = Duration::from_secs(1);
    let mut storage = NetworkBlockDevice::new();
    let served = storage.serve(SIZE, SIZE);
    let mounted = Mounted::new("ejected-storage");
    let base = empty_disk("ejected-base");
    let directory = Directory::new("ejected");
    let socket = directory.0.join("socket");
    let overlay = mounted.0.0.join("overlay");
    let mut spec = serving(base.path(), &overlay, &socket);
    spec.lifecycle.hotplug = true;
    let vm = ConfinedVm::new(start(spec), ThreadKind::HotplugControl);
    change(&socket, "earlier");
    mounted.sync();
    // The overlay lacks this sector until a flush, and the guest does not flush the disk.
    let write = "echo LAST | busybox dd of=/dev/vdb bs=512 seek=8 conv=sync oflag=direct";
    ask(&socket, write);

    thread::scope(|scope| {
        let (locked, is_stuck) = channel();
        let (end, is_over) = channel::<()>();
        let served = &served;
        scope.spawn(move || {
            let _stuck = served.lock().unwrap();
            locked.send(()).unwrap();
            // A VM that waits for the storage fails the test, and must not block it forever.
            let _ = is_over.recv_timeout(DEADLINE / 6);
        });
        is_stuck.recv().unwrap();
        assert_eq!(ask(&socket, EJECT), "\nexit 0\n");
        let started = Instant::now();
        while started.elapsed() < 2 * SHORT {
            let asked = Instant::now();
            // The disk stays in the spec until its overlay is complete.
            assert_eq!(vm.disks(), ["disk0", DISK]);
            assert!(asked.elapsed() < SHORT, "{:?}", asked.elapsed());
            thread::sleep(Duration::from_millis(5));
        }
        drop(end);
    });
    vm.wait_for_disks(&["disk0"]);
    let disk = DiskSpec {
        id: Some("again".to_owned()),
        overlay: Some(overlay),
        ..DiskSpec::new(base.path())
    };
    let opened = with_overlay(&disk);
    vm.call(move |vm| vm.add_disk(disk, opened)).unwrap();
    let read = "busybox dd if=/dev/vdb bs=512 skip=8 count=1 2>/dev/null | busybox head -c 4";
    wait_for(&socket, read, "LAST");
    drop(vm);
}

/// A paused VM sends no more changes after its description, which must therefore lack the disk.
#[test]
#[ignore = "needs a lab host"]
fn the_overlay_of_an_ejected_disk_is_not_migrated() {
    let mut storage = NetworkBlockDevice::new();
    let served = storage.serve(SIZE, SIZE);
    let mounted = Mounted::new("ejected-copy-storage");
    let base = empty_disk("ejected-copy-base");
    let directory = Directory::new("ejected-copy");
    let socket = directory.0.join("socket");
    let mut spec = serving(base.path(), &mounted.0.0.join("overlay"), &socket);
    spec.lifecycle.hotplug = true;
    let vm = ConfinedVm::new(start(spec), ThreadKind::HotplugControl);
    change(&socket, "earlier");
    mounted.sync();
    // The overlay lacks this sector until a flush, and the guest does not flush the disk.
    let write = "echo LAST | busybox dd of=/dev/vdb bs=512 seek=8 conv=sync oflag=direct";
    ask(&socket, write);

    let (target, _destination) = connection(LONG_PAUSE);
    let refused = thread::scope(|scope| {
        let (locked, is_stuck) = channel();
        let served = &served;
        scope.spawn(move || {
            let _stuck = served.lock().unwrap();
            locked.send(()).unwrap();
            thread::sleep(Duration::from_secs(2));
        });
        is_stuck.recv().unwrap();
        assert_eq!(ask(&socket, EJECT), "\nexit 0\n");
        vm.call(|vm| vm.act(Action::Pause)).unwrap();
        assert_eq!(vm.disks(), ["disk0", DISK]);
        vm.call(move |vm| vm.save(copying(target)))
    });
    let error = refused.unwrap_err();
    assert!(
        matches!(error, SnapshotError::OverlayNotCopyable { .. }),
        "{error}"
    );
    assert_eq!(vm.disks(), ["disk0"]);
    drop(vm);
}

/// The storage of the first overlay does not respond when the guest releases the second disk, so
/// the VM learns of the second disk only after it has written the first overlay.
#[test]
#[ignore = "needs a lab host"]
fn a_fork_waits_for_the_overlays_of_all_released_disks() {
    /// The time for the fork to begin its wait for the first overlay.
    const START: Duration = Duration::from_millis(500);
    if has_run_alone() {
        return;
    }
    let mut storage = NetworkBlockDevice::new();
    let served = storage.serve(SIZE, SIZE);
    let mounted = Mounted::new("both-released-storage");
    let base = empty_disk("both-released-base");
    let directory = Directory::new("both-released");
    let at = |name: &str| directory.0.join(name);
    let socket = at("socket");
    let mut spec = serving(base.path(), &mounted.0.0.join("overlay"), &socket);
    spec.disks.push(DiskSpec {
        overlay: Some(at("third")),
        ..DiskSpec::new(base.path())
    });
    spec.lifecycle.forkable = true;
    spec.lifecycle.hotplug = true;
    let vm = ConfinedVm::new(start(spec), ThreadKind::ForkingControl);
    change(&socket, "earlier");
    mounted.sync();
    // Both overlays lack a sector until a flush, and the guest does not flush the disks.
    for disk in ["vdb", "vdc"] {
        let write = format!("echo LAST | busybox dd of=/dev/{disk} bs=512 conv=sync oflag=direct");
        ask(&socket, &write);
    }

    let overlays = ["of-second", "of-third"].map(|name| NewOverlay::create(&at(name)).unwrap());
    let refused = thread::scope(|scope| {
        let (locked, is_stuck) = channel();
        let (begin, has_begun) = channel::<()>();
        // No thread may end during a fork, so this one ends after the call.
        let (end, is_over) = channel::<()>();
        let served = &served;
        scope.spawn(move || {
            let stuck = served.lock().unwrap();
            locked.send(()).unwrap();
            let _ = has_begun.recv_timeout(DEADLINE / 6);
            thread::sleep(START);
            drop(stuck);
            let _ = is_over.recv();
        });
        is_stuck.recv().unwrap();
        for eject in [EJECT.to_owned(), EJECT.replace("vdb", "vdc")] {
            assert_eq!(ask(&socket, &eject), "\nexit 0\n");
        }
        let refused = vm.call(move |vm| {
            begin.send(()).unwrap();
            fork(vm, Vec::new(), overlays.into()).map_err(|error| error.code())
        });
        drop(end);
        refused
    });
    // The VM no longer has any disk with an overlay.
    assert_eq!(refused.unwrap_err(), ErrorCode::InvalidValue);
    assert_eq!(vm.disks(), ["disk0"]);
    drop(vm);
}
