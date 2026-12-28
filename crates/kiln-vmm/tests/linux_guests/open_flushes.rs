//! Flushes of guests that are open during a fork or a snapshot, on storage that does not respond.

use std::io::pipe;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use kiln_units::ByteSize;
use kiln_vmm::{Child, ChildVsock, NewOverlay, Vm};
use serde_json::json;

use crate::forks::{child, confine, end, no_console};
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
const FLUSH: &str = "(echo flushed | busybox dd of=/dev/vdb bs=512 conv=fsync,sync; \
    echo ENDED $? >/tmp/end) </dev/null >/dev/null 2>&1 &";

/// The time for the guest to begin the flush.
const START: &str = "sleep 0.3";

/// An ext4 file system on a block device. A drop unmounts it.
struct Mounted(Directory);

impl Mounted {
    fn new(name: &str) -> Self {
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
fn start_on(mounted: &Mounted, base: &Path, socket: &Path) -> Vm {
    let mut spec = serving(base, &mounted.0.0.join("overlay"), socket);
    spec.memory.size = ByteSize::from_mib(128);
    spec.lifecycle.forkable = true;
    let vm = start(spec);
    change(socket, "earlier");
    mounted.sync();
    vm
}

/// Returns whether the flush of a guest has ended. It must be successful.
fn has_ended(socket: &Path) -> bool {
    let answer = ask(socket, "cat /tmp/end 2>/dev/null; true");
    assert!(
        ["\nexit 0\n", "ENDED 0\n\nexit 0\n"].contains(&&*answer),
        "{answer}"
    );
    answer.starts_with("ENDED")
}

/// Waits until the flush of a guest has ended.
fn wait_for_end(socket: &Path) {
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
