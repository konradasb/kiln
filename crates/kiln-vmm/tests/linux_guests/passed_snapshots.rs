//! Restores with passed file descriptors in place of the paths of snapshots and memory servers.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::thread;

use kiln_error_codes::ErrorCode;
use kiln_memory_protocol::Client;
use kiln_snapshot::MEMORY_FILE;
use kiln_spec::{MemoryLoad, SavedClock, SavedMemory, SpecOverrides};
use kiln_vmm::{Action, PassedFiles, Provisions, RestoreError, SavedVm, Vm};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use serde_json::{Value, json};

use crate::lazy_restore::{SUM, vm_with_file};
use crate::memory_server::from_server;
use crate::overlays::{empty_disk, serving, start};
use crate::saved_disks::{change, content, save, temporary};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, save_paused};
use crate::vsock::ask;

/// Restores the snapshot in descriptor 9000. The parents are in the descriptors that follow.
fn restore(
    directories: &[&Directory],
    memory: &SavedMemory,
    overrides: Value,
    connection: Option<OwnedFd>,
) -> Result<Vm, RestoreError> {
    let opened = directories
        .iter()
        .map(|directory| File::open(&directory.0).unwrap().into());
    // This process has no descriptors with these numbers.
    let files: PassedFiles = (9000..)
        .zip(opened)
        .chain(connection.map(|file| (9100, file)))
        .collect();
    let parents = (9001..).take(directories.len() - 1);
    let parents = parents.map(|number| format!("/dev/fd/{number}").into());
    let saved = SavedVm::open_passed(Path::new("/dev/fd/9000"), &files)?;
    let mut saved = saved.with_parents(parents.collect());
    let overrides = SpecOverrides::from_value(overrides).unwrap();
    saved.override_spec(&overrides).unwrap();
    let provisions = Provisions {
        files,
        ..Provisions::default()
    };
    saved.restore(memory, SavedClock::CatchUp, provisions)
}

/// Returns whether this process has a directory open.
fn is_open(directory: &Directory) -> bool {
    let path = fs::canonicalize(&directory.0).unwrap();
    let mut files = fs::read_dir("/proc/self/fd").unwrap();
    // A file of another test can be closed at any time.
    files.any(|file| fs::read_link(file.unwrap().path()).is_ok_and(|target| target == path))
}

#[test]
#[ignore = "needs a lab host"]
fn a_chain_with_a_disk_is_restored_from_passed_directories() {
    let base = empty_disk("passed-chain-base");
    let files = Directory::new("passed-chain");
    let socket = files.0.join("socket");
    let mut vm = start(temporary(base.path(), &files.0, &socket));
    change(&socket, "oldest_");
    let (full, id, _) = save(&mut vm, "passed-chain-full", None);
    change(&socket, "newest_");
    let (newest, _, _) = save(&mut vm, "passed-chain-newest", Some(id));
    vm.kill();
    drop(vm);
    for load in [MemoryLoad::Lazy, MemoryLoad::Eager] {
        let mut vm = restore(&[&newest, &full], &load.into(), json!({}), None).unwrap();
        // An open directory would let a compromised process leave its jail.
        assert!(!is_open(&newest) && !is_open(&full));
        vm.act(Action::Resume).unwrap();
        assert_eq!(content(&socket), "newest_");
        change(&socket, "changed");
        vm.kill();
    }
    let error = restore(&[&newest], &MemoryLoad::Lazy.into(), json!({}), None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotParentMissing, "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_persistent_overlay_requires_the_path_of_the_snapshot() {
    let base = empty_disk("passed-layer-base");
    let [overlay, new] = ["passed-layer", "passed-layer-new"].map(ScratchFile::new);
    let files = Directory::new("passed-layer-files");
    let socket = files.0.join("socket");
    let mut vm = start(serving(base.path(), overlay.path(), &socket));
    change(&socket, "written");
    let (saved, _, _) = save(&mut vm, "passed-layer-saved", None);
    vm.kill();
    drop(vm);
    let onto = |overlay| {
        let overrides = json!({ "disks": { "disk1": overlay } });
        restore(&[&saved], &MemoryLoad::Lazy.into(), overrides, None)
    };
    let error = onto(json!({ "overlay": new.path() })).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidValue, "{error}");
    assert!(error.to_string().contains("`disk1`"), "{error}");
    let mut vm = onto(json!({ "temporary_overlay": files.0 })).unwrap();
    vm.act(Action::Resume).unwrap();
    assert_eq!(content(&socket), "written");
}

#[test]
#[ignore = "needs a lab host"]
fn a_memory_server_can_be_a_passed_connection() {
    let [socket, disk] = ["passed-served", "passed-served-disk"].map(ScratchFile::new);
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, sum) = vm_with_file(socket.path(), disk.path());
    let saved = save_paused(&mut vm, "passed-served-saved");
    drop(vm);
    let path = saved.0.join(MEMORY_FILE);
    let memory = File::open(&path).unwrap();
    fs::remove_file(path).unwrap();
    let pair = socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    );
    let (kiln, server) = pair.unwrap();
    let server = thread::spawn(move || Client::from(server).serve(&memory).map(drop));
    let source = from_server(Path::new("/dev/fd/9100"), MemoryLoad::Lazy);
    let mut vm = restore(&[&saved], &source, json!({}), Some(kiln)).unwrap();
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(socket.path(), SUM), sum);
    vm.kill();
    drop(vm);
    // The end of the VM closes the connection, before or after the last page.
    if let Err(error) = server.join().unwrap() {
        assert_ne!(error.kind(), ErrorKind::InvalidData, "{error}");
    }
    let null = File::open("/dev/null").unwrap();
    let error = restore(&[&saved], &source, json!({}), Some(null.into())).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MemoryNotServed, "{error}");
}
