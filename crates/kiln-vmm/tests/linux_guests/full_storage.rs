//! Forks of disks on a full file system.

use std::env::current_exe;
use std::fs;
use std::io::{ErrorKind, pipe};
use std::os::unix::net::UnixListener;
use std::process::Command;
use std::thread;
use std::time::Duration;

use kiln_units::ByteSize;
use kiln_vmm::{Child, ChildVsock, NewOverlay};

use crate::forks::{child, confine, end, no_console};
use crate::open_flushes::{FLUSH, Mounted, has_ended, wait_for_end};
use crate::overlays::{empty_disk, serving, start};
use crate::own_process::{fork, has_run_with};
use crate::saved_disks::change;
use crate::snapshots::Directory;
use crate::vsock::ask;

/// The size of the file system.
const SIZE: usize = 1 << 20;

/// The time for several attempts to write the layer.
const ATTEMPTS: Duration = Duration::from_millis(2500);

/// The settler cannot write the map of the parent's overlay, because the page of the map has no
/// space yet.
#[test]
#[ignore = "needs a lab host"]
fn flushes_after_a_fork_wait_for_space() {
    // The file system is visible only in the mount namespace of this test.
    let mut alone = Command::new("unshare");
    alone.arg("--mount").arg(current_exe().unwrap());
    if has_run_with(alone) {
        return;
    }
    let full = Mounted::in_memory("full-storage", SIZE);
    let base = empty_disk("full-base");
    let directory = Directory::new("full");
    let at = |name: &str| directory.0.join(name);
    let mut spec = serving(base.path(), &full.0.0.join("overlay"), &at("parent"));
    spec.memory.size = ByteSize::from_mib(128);
    spec.lifecycle.forkable = true;
    let mut vm = start(spec);
    change(&at("parent"), "earlier");
    let filler = full.0.0.join("filler");
    let error = fs::write(&filler, vec![1; SIZE]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StorageFull);

    let (end_reader, end_writer) = pipe().unwrap();
    let overlay = |name: &str| NewOverlay::create(&at(&format!("{name}.overlay"))).unwrap();
    let vsock = ChildVsock {
        listener: UnixListener::bind(at("child")).unwrap(),
        path: at("child"),
        guest_cid: None,
    };
    let (of_child, of_parent, console) = (overlay("child"), overlay("parent"), no_console());
    let (processes, vm) = thread::spawn(move || {
        confine(&vm);
        let child = Child {
            vsock: Some(vsock),
            overlays: vec![of_child],
            ..child("child", console, end_reader.into())
        };
        let forked = fork(&mut vm, vec![child], vec![of_parent]).unwrap();
        let children = forked.children.into_iter().map(Result::unwrap);
        (children.chain(forked.settler).collect::<Vec<_>>(), vm)
    })
    .join()
    .unwrap();
    let sockets = ["parent", "child"].map(at);
    for socket in &sockets {
        ask(socket, FLUSH);
    }
    thread::sleep(ATTEMPTS);
    for socket in &sockets {
        assert!(!has_ended(socket));
    }
    fs::remove_file(filler).unwrap();
    for socket in &sockets {
        wait_for_end(socket);
    }
    drop(vm);
    end(processes, end_writer);
}
