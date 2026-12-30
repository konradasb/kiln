//! Guests whose working set is loaded ahead of them.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use kiln_error_codes::ErrorCode;
use kiln_snapshot::{SnapshotId, WORKING_SET_FILE, WorkingSet};
use kiln_spec::MemoryLoad;
use kiln_vmm::{Action, RecordError, Vm};

use crate::incremental;
use crate::lazy_restore::{SUM, vm_with_file};
use crate::machine::spec_with_root;
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, restore, save_paused};
use crate::vsock::ask;

/// The size of the file in the guest memory, in pages.
const FILE_PAGES: u64 = 40 << 8;

/// Returns the path of the working set of a snapshot.
fn working_set(directory: &Directory) -> PathBuf {
    directory.0.join(WORKING_SET_FILE)
}

/// Records the working set of a VM.
fn record(vm: &Vm, snapshot: SnapshotId, path: &Path) -> Result<WorkingSet, RecordError> {
    vm.record_working_set(snapshot, File::create(path).unwrap())
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_with_a_working_set_is_complete() {
    let (socket, disk) = (
        ScratchFile::new("early-socket"),
        ScratchFile::new("early-disk"),
    );
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, sum) = vm_with_file(socket.path(), disk.path());
    let saved = save_paused(&mut vm, "early");
    let id = incremental::id(&saved);
    // The VM was not restored.
    let path = working_set(&saved);
    let error = record(&vm, id, &path).unwrap_err();
    assert_eq!(error.code(), ErrorCode::WorkingSetUnknown, "{error}");
    // Neither was a VM without vCPUs.
    let planned = Vm::plan(spec_with_root(), None).unwrap();
    let error_of_planned = record(&planned, id, &path).unwrap_err();
    assert_eq!(error_of_planned.to_string(), error.to_string());
    drop((vm, planned));
    fs::remove_file(&path).unwrap();

    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    assert!(ask(socket.path(), "echo here").starts_with("here"));
    let first = record(&vm, id, &path).unwrap();
    let [read, written] = first.page_counts();
    println!("an answer takes {read} pages that are read and {written} that are written");
    assert!((50..FILE_PAGES).contains(&(read + written)));
    assert_eq!(ask(socket.path(), SUM), sum);
    let [read_with_file, _] = record(&vm, id, &path).unwrap().page_counts();
    assert!(read_with_file >= FILE_PAGES, "{read_with_file}");
    let other = record(&vm, "ab".repeat(16).parse().unwrap(), &path).unwrap_err();
    assert_eq!(other.code(), ErrorCode::WorkingSetUnknown, "{other}");
    // The check protects files that were passed by mistake.
    fs::write(&path, "mine").unwrap();
    let file = File::options().append(true).open(&path).unwrap();
    let error = vm.record_working_set(id, file).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotNotWritten, "{error}");
    drop(vm);

    // The guest is the same with a small working set, a large one and an invalid one.
    let mut large = first.clone();
    large.written = std::iter::once(0..256 << 8).collect();
    for set in [Some(first), Some(large), None] {
        match &set {
            Some(set) => set.write(&mut File::create(&path).unwrap()).unwrap(),
            None => fs::write(&path, "{\"kiln_working_set\":1}").unwrap(),
        }
        for load in [MemoryLoad::Lazy, MemoryLoad::Eager] {
            let mut vm = restore(&saved, load);
            vm.act(Action::Resume).unwrap();
            assert_eq!(ask(socket.path(), SUM), sum);
            let again = ScratchFile::new("early-again");
            let is_known = record(&vm, id, again.path()).is_ok();
            assert_eq!(is_known, set.is_none() && load == MemoryLoad::Lazy);
        }
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_can_be_killed_saved_and_restarted_during_the_read_ahead() {
    let (socket, disk) = (
        ScratchFile::new("ahead-socket"),
        ScratchFile::new("ahead-disk"),
    );
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, sum) = vm_with_file(socket.path(), disk.path());
    let saved = save_paused(&mut vm, "ahead");
    drop(vm);
    let everything = WorkingSet {
        snapshot: incremental::id(&saved),
        read: Vec::new(),
        written: std::iter::once(0..256 << 8).collect(),
    };
    let mut file = File::create(working_set(&saved)).unwrap();
    everything.write(&mut file).unwrap();

    // All of these actions occur during the read-ahead.
    drop(restore(&saved, MemoryLoad::Lazy));
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    let again = save_paused(&mut vm, "ahead-again");
    vm.act(Action::Resume).unwrap();
    vm.kill();
    vm.act(Action::Start).unwrap();
    assert!(ask(socket.path(), "echo booted").starts_with("booted"));
    let path = ScratchFile::new("ahead-set");
    let error = record(&vm, everything.snapshot, path.path()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::WorkingSetUnknown, "{error}");
    drop(vm);
    let mut vm = restore(&again, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(socket.path(), SUM), sum);
}
