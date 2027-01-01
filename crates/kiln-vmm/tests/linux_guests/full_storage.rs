//! Forks and snapshots on a full file system.

use std::env::current_exe;
use std::fs;
use std::io::{ErrorKind, pipe};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use kiln_error_codes::ErrorCode;
use kiln_snapshot::DiskContents;
use kiln_units::ByteSize;
use kiln_vmm::{Child, ChildVsock, NewOverlay, VmState};
use serde_json::json;

use crate::forks::{child, confine, end, no_console};
use crate::open_flushes::{FLUSH, Mounted, has_ended, wait_for_end};
use crate::overlays::{empty_disk, serving, start};
use crate::own_process::{fork, has_run_with};
use crate::saved_disks::{change, content, restore, save, temporary};
use crate::snapshots::{Directory, outcome};
use crate::vsock::ask;

/// The size of the file system.
const SIZE: usize = 1 << 20;

/// The time for several attempts to write the layer.
const ATTEMPTS: Duration = Duration::from_millis(2500);

/// Writes to the file until the file system with this size is full.
fn fill(filler: &Path, size: usize) {
    let error = fs::write(filler, vec![1; size + 1]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StorageFull);
}

/// Does the same as [`has_run_alone`](crate::own_process::has_run_alone) in a new mount namespace.
/// The full file system is then visible only to the calling test.
fn has_run_with_own_mounts() -> bool {
    let mut alone = Command::new("unshare");
    alone.arg("--mount").arg(current_exe().unwrap());
    has_run_with(alone)
}

/// The settler cannot write the map of the parent's overlay, because the page of the map has no
/// space yet.
#[test]
#[ignore = "needs a lab host"]
fn flushes_after_a_fork_wait_for_space() {
    if has_run_with_own_mounts() {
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
    fill(&filler, SIZE);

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

/// The guest continues after the failure, and no change since the parent is lost: the next
/// incremental snapshot contains all of them.
#[test]
#[ignore = "needs a lab host"]
fn an_incremental_snapshot_succeeds_once_there_is_space() {
    /// The size of the file system, which has space for the changes of the guest.
    const SIZE: usize = 128 << 20;

    if has_run_with_own_mounts() {
        return;
    }
    let full = Mounted::in_memory("full-snapshots", SIZE);
    let base = empty_disk("full-snapshot-base");
    let directory = Directory::new("full-snapshot");
    let socket = directory.0.join("socket");
    let mut spec = temporary(base.path(), &directory.0, &socket);
    spec.memory.size = ByteSize::from_mib(128);
    let mut vm = start(spec);
    change(&socket, "first__");
    let (parent, parent_id, _) = save(&mut vm, "full-snapshot-parent", None);
    change(&socket, "second_");

    let filler = full.0.0.join("filler");
    fill(&filler, SIZE);
    let child = Directory(full.0.0.join("child"));
    fs::create_dir(&child.0).unwrap();
    for _ in 0..2 {
        let saved = vm.save(child.files_with_disk(Some(parent_id)));
        let error = saved.and_then(|()| outcome(&mut vm)).unwrap_err();
        assert_eq!(error.code(), ErrorCode::SnapshotNotWritten, "{error}");
        let text = error.to_string();
        assert!(text.contains("No space left on device"), "{text}");
        assert_eq!(vm.state(), VmState::Running);
        assert_eq!(content(&socket), "second_");
        // The unusable files do not occupy the space that the host lacks.
        for file in fs::read_dir(&child.0).unwrap() {
            let file = file.unwrap();
            assert_eq!(file.metadata().unwrap().len(), 0, "{:?}", file.path());
        }
    }
    fs::remove_file(filler).unwrap();
    vm.save(child.files_with_disk(Some(parent_id))).unwrap();
    let saved = outcome(&mut vm).unwrap();
    assert_eq!(saved.disks[0].contents, DiskContents::Changes);
    drop(vm);

    let _ = fs::remove_file(&socket);
    let vm = restore(&child, &[&parent], json!({})).unwrap();
    assert_eq!(content(&socket), "second_");
    drop(vm);
}
