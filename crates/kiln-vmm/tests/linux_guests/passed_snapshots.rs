//! Restores with passed file descriptors in place of the paths of snapshots and memory servers.

use std::fs::{self, File};
use std::io::{ErrorKind, pipe};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::thread;

use kiln_error_codes::ErrorCode;
use kiln_memory_protocol::Client;
use kiln_snapshot::MEMORY_FILE;
use kiln_spec::{MemoryLoad, SavedClock, SavedMemory, SpecOverrides};
use kiln_vmm::{
    Action, Child, ChildVsock, NewOverlay, PassedFiles, Provisions, RestoreError, SavedVm, Vm,
};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use serde_json::{Value, json};

use crate::forks::{child, confine, end, no_console};
use crate::lazy_restore::{SUM, vm_with_file};
use crate::memory_server::from_server;
use crate::overlays::{empty_disk, serving, start};
use crate::own_process::{fork, has_run_alone};
use crate::saved_disks::{self, DISK, change, content, save, temporary};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, save_paused};
use crate::vsock::ask;

/// Restores the snapshot in descriptor 9000. The parents are in the descriptors that follow, and
/// the other files have their own numbers.
fn restore(
    directories: &[&Directory],
    memory: &SavedMemory,
    overrides: Value,
    others: Vec<(u32, OwnedFd)>,
) -> Result<Vm, RestoreError> {
    let opened = directories
        .iter()
        .map(|directory| File::open(&directory.0).unwrap().into());
    // This process has no descriptors with these numbers.
    let files: PassedFiles = (9000..).zip(opened).chain(others).collect();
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

/// The files of snapshots, which only the test has opened.
struct SeparateFiles {
    /// The files, with the paths that they replace.
    files: Vec<(PathBuf, File)>,
    /// The paths of the snapshots after the first one.
    parents: Vec<PathBuf>,
}

impl SeparateFiles {
    /// Opens the files of the snapshots in these directories. The snapshots then have the paths
    /// `/nonexistent/0`, `/nonexistent/1` and so on.
    fn open(directories: &[&Directory]) -> Self {
        let snapshot = |number: usize| Path::new("/nonexistent").join(number.to_string());
        let parents = (1..directories.len()).map(snapshot).collect();
        let directories = directories.iter().enumerate();
        let files = directories.flat_map(|(number, directory)| {
            let snapshot = snapshot(number);
            let entries = fs::read_dir(&directory.0).unwrap().map(Result::unwrap);
            entries.map(move |entry| {
                let file = File::open(entry.path()).unwrap();
                (snapshot.join(entry.file_name()), file)
            })
        });
        Self {
            files: files.collect(),
            parents,
        }
    }

    /// Returns the path that refers to the open file with this path.
    fn descriptor(&self, path: &str) -> PathBuf {
        let mut paths = self.files.iter().map(|(file, _)| file);
        let index = paths.position(|file| file == Path::new(path)).unwrap();
        format!("/dev/fd/{}", 9000 + index).into()
    }

    /// Restores the first snapshot. The others are its ancestors.
    fn restore(&self, memory: &SavedMemory, overrides: Value) -> Result<Vm, RestoreError> {
        // The duplicates share the offsets of the open files with those of earlier restores.
        let files = self.files.iter().map(|(_, file)| file.try_clone().unwrap());
        let files: PassedFiles = (9000..).zip(files.map(OwnedFd::from)).collect();
        let replaced = self.files.iter().map(|(path, _)| {
            let path = path.to_str().unwrap();
            (path.into(), self.descriptor(path))
        });
        let files = files.replacing(replaced.collect());
        let saved = SavedVm::open_passed(Path::new("/nonexistent/0"), &files)?;
        let mut saved = saved.with_parents(self.parents.clone());
        let overrides = SpecOverrides::from_value(overrides).unwrap();
        saved.override_spec(&overrides).unwrap();
        let provisions = Provisions {
            files,
            ..Provisions::default()
        };
        saved.restore(memory, SavedClock::CatchUp, provisions)
    }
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
        let mut vm = restore(&[&newest, &full], &load.into(), json!({}), Vec::new()).unwrap();
        // An open directory would let a compromised process leave its jail.
        assert!(!is_open(&newest) && !is_open(&full));
        vm.act(Action::Resume).unwrap();
        assert_eq!(content(&socket), "newest_");
        change(&socket, "changed");
        vm.kill();
    }
    let error = restore(&[&newest], &MemoryLoad::Lazy.into(), json!({}), Vec::new()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotParentMissing, "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_chain_with_a_disk_is_restored_from_single_files() {
    let base = empty_disk("single-files-base");
    let files = Directory::new("single-files");
    let socket = files.0.join("socket");
    let mut vm = start(temporary(base.path(), &files.0, &socket));
    change(&socket, "oldest_");
    let (full, id, _) = save(&mut vm, "single-files-full", None);
    change(&socket, "newest_");
    let (newest, _, _) = save(&mut vm, "single-files-newest", Some(id));
    vm.kill();
    drop(vm);
    let separate = SeparateFiles::open(&[&newest, &full]);
    for load in [MemoryLoad::Lazy, MemoryLoad::Eager] {
        let mut vm = separate.restore(&load.into(), json!({})).unwrap();
        vm.act(Action::Resume).unwrap();
        assert_eq!(content(&socket), "newest_");
        change(&socket, "changed");
        vm.kill();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_single_file_of_a_snapshot_becomes_a_layer() {
    let saved = SavedDisk::new("single-layer");
    let separate = SeparateFiles::open(&[&saved.snapshot]);
    let overrides = json!({ "disks": { DISK: { "overlay": saved.at("second") } } });
    let mut vm = separate
        .restore(&MemoryLoad::Lazy.into(), overrides)
        .unwrap();
    let layer = separate.descriptor(&format!("/nonexistent/0/disk-{DISK}"));
    assert_eq!(vm.spec().disks[1].layers, [layer]);
    vm.act(Action::Resume).unwrap();
    assert_eq!(content(&saved.at("socket")), "written");
    change(&saved.at("socket"), "changed");
    vm.kill();
}

/// A snapshot of a VM whose second disk, with the content "written", has an overlay.
struct SavedDisk {
    base: ScratchFile,
    /// The directory of the socket and the overlays.
    files: Directory,
    /// The snapshot, which contains the second disk.
    snapshot: Directory,
}

impl SavedDisk {
    fn new(name: &str) -> Self {
        let base = empty_disk(&format!("{name}-base"));
        let files = Directory::new(name);
        let mut spec = serving(base.path(), &files.0.join("first"), &files.0.join("socket"));
        spec.lifecycle.forkable = true;
        let mut vm = start(spec);
        change(&files.0.join("socket"), "written");
        let (snapshot, _, _) = save(&mut vm, &format!("{name}-snapshot"), None);
        vm.kill();
        Self {
            base,
            files,
            snapshot,
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.files.0.join(name)
    }

    /// Opens a file for reading and writing.
    fn overlay(&self, name: &str) -> OwnedFd {
        let mut options = File::options();
        options.read(true).write(true).create(true).truncate(false);
        options.open(self.at(name)).unwrap().into()
    }

    /// Restores the snapshot with these files in place of paths.
    fn restore(&self, disk: &Value, others: Vec<(u32, OwnedFd)>) -> Result<Vm, RestoreError> {
        let overrides = json!({ "disks": { DISK: disk } });
        restore(
            &[&self.snapshot],
            &MemoryLoad::Lazy.into(),
            overrides,
            others,
        )
    }
}

#[test]
#[ignore = "needs a lab host"]
fn all_files_of_a_saved_disk_can_be_passed() {
    let saved = SavedDisk::new("passed-disk");
    let base = || File::open(saved.base.path()).unwrap().into();
    let persistent = json!({ "path": "/dev/fd/9010", "overlay": "/dev/fd/9011" });
    let temporary = json!({ "path": "/dev/fd/9010", "temporary_overlay": "/dev/fd/9011" });
    for (disk, is_temporary) in [(&persistent, false), (&temporary, true)] {
        let overlay = if is_temporary {
            File::open(&saved.files.0).unwrap().into()
        } else {
            saved.overlay("second")
        };
        let files = vec![(9010, base()), (9011, overlay)];
        let mut vm = saved.restore(disk, files).unwrap();
        assert!(!is_open(&saved.snapshot) && !is_open(&saved.files));
        vm.act(Action::Resume).unwrap();
        assert_eq!(content(&saved.at("socket")), "written");
        change(&saved.at("socket"), "changed");
        assert_eq!(content(&saved.at("socket")), "changed");
        vm.kill();
    }

    // A descriptor without write access cannot be an overlay, and a file no directory.
    let read_only = File::open(saved.at("second")).unwrap().into();
    for (disk, overlay) in [(&persistent, read_only), (&temporary, base())] {
        let files = vec![(9010, base()), (9011, overlay)];
        let error = saved.restore(disk, files).unwrap_err();
        assert!(error.to_string().contains("`disk1`"), "{error}");
    }
    let other = empty_disk("passed-disk-other");
    let larger = File::options().write(true).open(other.path()).unwrap();
    larger.set_len(2 << 20).unwrap();
    let files = vec![
        (9010, File::open(other.path()).unwrap().into()),
        (9011, saved.overlay("third")),
    ];
    let error = saved.restore(&persistent, files).unwrap_err();
    assert!(error.to_string().contains("`disk1`"), "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_from_a_passed_snapshot_can_be_saved_and_created_again() {
    let saved = SavedDisk::new("passed-again");
    let socket = saved.at("socket");
    let mut vm = saved
        .restore(&json!({ "overlay": saved.at("second") }), Vec::new())
        .unwrap();
    let layer = PathBuf::from("/dev/fd/9000").join(saved.snapshot.disk().file_name().unwrap());
    assert_eq!(vm.spec().disks[1].layers, [&*layer]);
    vm.act(Action::Resume).unwrap();
    change(&socket, "changed");
    let second = save_paused(&mut vm, "passed-again-later");
    let mut spec = vm.spec().clone();
    vm.kill();
    drop(vm);

    // The layer must be replaced, because the number of the descriptor is no longer valid.
    let mut opened = SavedVm::open(&second.0).unwrap();
    let error = opened.override_spec(&SpecOverrides::default()).unwrap_err();
    assert_eq!(error.pointer(), "/disks/1/layers/0", "{error}");
    let replaced = json!({ "disks": { DISK: { "layers": [saved.snapshot.disk()] } } });
    let mut vm = saved_disks::restore(&second, &[], replaced).unwrap();
    assert_eq!(content(&socket), "changed");
    vm.kill();
    drop(vm);

    // The same spec requires the same descriptors.
    let error = Vm::new(spec.clone(), None).unwrap_err();
    assert!(error.to_string().contains("was not passed"), "{error}");
    let provisions = |file: File| Provisions {
        files: PassedFiles::from_iter([(9000, file.into())]),
        ..Provisions::default()
    };
    let directory = File::open(&saved.snapshot.0).unwrap();
    let mut vm = Vm::new(spec.clone(), provisions(directory)).unwrap();
    vm.act(Action::Start).unwrap();
    assert_eq!(content(&socket), "changed");
    vm.kill();
    drop(vm);

    // A layer can also be passed as a file, but not for writing.
    spec.disks[1].layers = vec!["/dev/fd/9000".into()];
    let layer = File::open(saved.snapshot.disk()).unwrap();
    let mut vm = Vm::new(spec.clone(), provisions(layer)).unwrap();
    vm.act(Action::Start).unwrap();
    assert_eq!(content(&socket), "changed");
    vm.kill();
    drop(vm);
    let mut options = File::options();
    let writable = options.read(true).write(true).open(saved.snapshot.disk());
    let error = Vm::new(spec, provisions(writable.unwrap())).unwrap_err();
    assert!(error.to_string().contains("reading only"), "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_from_a_passed_snapshot_can_be_forked() {
    if has_run_alone() {
        return;
    }
    let saved = SavedDisk::new("passed-fork");
    let mut vm = saved
        .restore(&json!({ "overlay": saved.at("second") }), Vec::new())
        .unwrap();
    vm.act(Action::Resume).unwrap();
    change(&saved.at("socket"), "earlier");
    let overlay = |name: &str| NewOverlay::create(&saved.at(name)).unwrap();
    let vsock = ChildVsock {
        listener: UnixListener::bind(saved.at("child")).unwrap(),
        path: saved.at("child"),
        guest_cid: None,
    };
    let (of_child, of_parent) = (overlay("of-child"), overlay("of-parent"));
    let (end_reader, end_writer) = pipe().unwrap();
    // The confined thread cannot open files.
    let console = no_console();
    let (children, _vm): (Vec<_>, _) = thread::spawn(move || {
        confine(&vm);
        let child = Child {
            vsock: Some(vsock),
            overlays: vec![of_child],
            ..child("child", console, end_reader.into())
        };
        let forked = fork(&mut vm, vec![child], vec![of_parent]).unwrap();
        let children = forked.children.into_iter().map(Result::unwrap);
        (children.chain(forked.settler).collect(), vm)
    })
    .join()
    .unwrap();
    change(&saved.at("socket"), "parent_");
    assert_eq!(content(&saved.at("child")), "earlier");
    end(children, end_writer);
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
    let mut vm = restore(&[&saved], &source, json!({}), vec![(9100, kiln)]).unwrap();
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(socket.path(), SUM), sum);
    vm.kill();
    drop(vm);
    // The end of the VM closes the connection, before or after the last page.
    if let Err(error) = server.join().unwrap() {
        assert_ne!(error.kind(), ErrorKind::InvalidData, "{error}");
    }
    let null = File::open("/dev/null").unwrap();
    let error = restore(&[&saved], &source, json!({}), vec![(9100, null.into())]).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MemoryNotServed, "{error}");
}
