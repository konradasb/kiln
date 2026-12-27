//! Incremental snapshots.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::Instant;

use kiln_error_codes::ErrorCode;
use kiln_snapshot::{CHANGED_PAGES_FILE, Description, MEMORY_FILE, PageSet, SnapshotId};
use kiln_spec::{MemoryLoad, MemoryOverrides, SavedClock, SavedMemory, SpecOverrides};
use kiln_vmm::{Action, SavedVm, Vm, VmState, merge_snapshots};

use crate::lazy_restore::{SUM, vm_with_file};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, outcome, save_paused};
use crate::vsock::ask;

/// The size of a page.
const PAGE: usize = 4096;

/// The maximum number of pages that differ in two snapshots of a VM that has not run in between:
/// KVM writes the time to one page, and vsock the reset of its connections to another.
const DIFFERENT_PAGES: usize = 2;

/// Returns the ID of a snapshot.
pub(crate) fn id(directory: &Directory) -> SnapshotId {
    SavedVm::open(&directory.0).unwrap().description().id
}

/// Restores an incremental snapshot, and tracks changes.
fn restore(directory: &Directory, parents: &[&Directory], load: MemoryLoad) -> Vm {
    let saved = SavedVm::open(&directory.0).unwrap();
    let saved = saved.with_parents(paths_of(parents));
    restore_tracked(saved, &load.into())
}

/// Restores a snapshot with this memory, and tracks changes.
pub(crate) fn restore_tracked(mut saved: SavedVm, memory: &SavedMemory) -> Vm {
    let overrides = SpecOverrides {
        memory: MemoryOverrides {
            track_changes: Some(true),
            ..MemoryOverrides::default()
        },
        ..SpecOverrides::default()
    };
    saved.override_spec(&overrides).unwrap();
    saved.restore(memory, SavedClock::CatchUp, None).unwrap()
}

/// Returns the paths of snapshots.
fn paths_of(snapshots: &[&Directory]) -> Vec<PathBuf> {
    snapshots
        .iter()
        .map(|snapshot| snapshot.0.clone())
        .collect()
}

/// Creates an incremental snapshot of a paused VM.
pub(crate) fn save(vm: &mut Vm, name: &str, parent: SnapshotId) -> (Directory, Description) {
    let directory = Directory::new(name);
    let started = Instant::now();
    vm.save(directory.incremental_files(parent)).unwrap();
    let description = outcome(vm).unwrap();
    let blocks = fs::metadata(directory.0.join(MEMORY_FILE))
        .unwrap()
        .blocks();
    println!("{name}: {} KiB in {:?}", blocks / 2, started.elapsed());
    assert_eq!(vm.state(), VmState::Paused);
    assert_eq!(description.parent, Some(parent));
    (directory, description)
}

/// Returns the pages in a snapshot.
fn changed_pages(directory: &Directory) -> PageSet {
    let bytes = fs::read(directory.0.join(CHANGED_PAGES_FILE)).unwrap();
    let memory = fs::metadata(directory.0.join(MEMORY_FILE)).unwrap();
    PageSet::from_bytes(&bytes, memory.len() / 4096).unwrap()
}

/// Merges incremental snapshots with the memory of a full one, as specified by the format.
fn merged(full: &Directory, increments: &[&Directory]) -> Vec<u8> {
    let read = |directory: &Directory| fs::read(directory.0.join(MEMORY_FILE)).unwrap();
    let mut memory = read(full);
    for increment in increments {
        let changes = read(increment);
        for range in changed_pages(increment).ranges() {
            let [start, end] =
                [range.start, range.end].map(|page| usize::try_from(page).unwrap() * PAGE);
            memory[start..end].copy_from_slice(&changes[start..end]);
        }
    }
    memory
}

/// Returns the pages that differ.
fn differences(one: &[u8], other: &[u8]) -> Vec<usize> {
    assert_eq!(one.len(), other.len());
    let pages = one.chunks(PAGE).zip(other.chunks(PAGE)).enumerate();
    let different = pages.filter(|(_, (one, other))| one != other);
    different.map(|(page, _)| page).collect()
}

/// Resumes a guest for a command, and pauses it again.
fn run(vm: &mut Vm, socket: &ScratchFile, command: &str) -> String {
    vm.act(Action::Resume).unwrap();
    let answer = ask(socket.path(), command);
    assert!(answer.ends_with("\nexit 0\n"), "{answer}");
    vm.act(Action::Pause).unwrap();
    answer
}

#[test]
#[ignore = "needs a lab host"]
fn a_chain_has_the_contents_of_a_full_snapshot() {
    let [socket, disk] = ["chain-socket", "chain-disk"].map(ScratchFile::new);
    // The writes of devices to the memory are also changes.
    let content: Vec<u8> = (0..251).cycle().take(8 << 20).collect();
    fs::write(disk.path(), content).unwrap();
    let (mut vm, sum) = vm_with_file(socket.path(), disk.path());
    let full = save_paused(&mut vm, "chain-full");
    drop(vm);

    let mut vm = restore(&full, &[], MemoryLoad::Lazy);
    let command = "busybox dd if=/dev/vdb of=/tmp/disk bs=1M count=4 iflag=direct 2>/dev/null; \
        busybox dd if=/dev/urandom of=/tmp/other bs=1M count=3 2>/dev/null; \
        busybox md5sum /tmp/disk /tmp/other";
    let first_sums = run(&mut vm, &socket, command);
    let (first, _) = save(&mut vm, "chain-first", id(&full));

    // The changes in a cancelled snapshot are also in the next one.
    let command = "busybox dd if=/dev/zero of=/tmp/other bs=1M count=2 conv=notrunc 2>/dev/null; \
        busybox dd if=/dev/urandom of=/tmp/last bs=1M count=1 2>/dev/null";
    run(&mut vm, &socket, command);
    let cancelled = Directory::new("chain-cancelled");
    vm.save(cancelled.incremental_files(id(&first))).unwrap();
    vm.cancel_snapshot();
    let sums = run(
        &mut vm,
        &socket,
        "busybox md5sum /tmp/disk /tmp/other /tmp/last",
    );
    let (second, _) = save(&mut vm, "chain-second", id(&first));
    let everything = save_paused(&mut vm, "chain-everything");
    drop(vm);

    let expected = fs::read(everything.0.join(MEMORY_FILE)).unwrap();
    let different = differences(&merged(&full, &[&first, &second]), &expected);
    println!("different pages: {different:?}");
    assert!(different.len() <= DIFFERENT_PAGES, "{different:?}");
    // Each snapshot contains only a part of the memory.
    for increment in [&first, &second] {
        let pages: u64 = changed_pages(increment)
            .ranges()
            .map(|r| r.end - r.start)
            .sum();
        assert!((256..16384).contains(&pages), "{pages}");
    }

    let sum_all = format!("{SUM}; busybox md5sum /tmp/disk /tmp/other /tmp/last");
    for load in [MemoryLoad::Lazy, MemoryLoad::Eager] {
        // The parents can be in any order, and unnecessary ones are ignored.
        let mut vm = restore(&second, &[&everything, &first, &full], load);
        let answer = run(&mut vm, &socket, &sum_all);
        let [file, _] = [&sum, &sums].map(|sums| sums.split("\n\n").next().unwrap());
        assert_eq!(answer, format!("{file}\n{sums}"));
        // This snapshot is itself a parent.
        let (third, _) = save(&mut vm, "chain-third", id(&second));
        drop(vm);
        let mut vm = restore(&third, &[&full, &first, &second], load);
        assert_eq!(run(&mut vm, &socket, &sum_all), answer);
        drop(vm);
        let mut vm = restore(&first, &[&full], load);
        let command = "busybox md5sum /tmp/disk /tmp/other";
        assert_eq!(run(&mut vm, &socket, command), first_sums);
    }

    // The merged snapshot is byte for byte the same, and the guest has all of its data.
    let [all, changes] = ["chain-all", "chain-changes"].map(Directory::unmade);
    merge_snapshots(&second.0, &paths_of(&[&first, &full]), None, &all.0, || {
        true
    })
    .unwrap();
    let memory = fs::read(all.0.join(MEMORY_FILE)).unwrap();
    assert!(memory == merged(&full, &[&first, &second]));
    merge_snapshots(
        &second.0,
        &paths_of(&[&first]),
        Some(id(&full)),
        &changes.0,
        || true,
    )
    .unwrap();
    for (snapshot, parents) in [(&all, &[][..]), (&changes, &[&full])] {
        let mut vm = restore(snapshot, parents, MemoryLoad::Lazy);
        let answer = run(&mut vm, &socket, &sum_all);
        assert!(answer.ends_with(&sums), "{answer}");
        // A descendant of the newest snapshot is also a descendant of the merged one.
        let (next, _) = save(&mut vm, "chain-next", id(&second));
        drop(vm);
        let mut vm = restore(&next, &[&all], MemoryLoad::Lazy);
        assert_eq!(run(&mut vm, &socket, &sum_all), answer);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn incremental_snapshots_work_after_a_reboot() {
    let [socket, disk] = ["again-socket", "again-disk"].map(ScratchFile::new);
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, _) = vm_with_file(socket.path(), disk.path());
    let full = save_paused(&mut vm, "again-full");
    drop(vm);
    let mut vm = restore(&full, &[], MemoryLoad::Lazy);
    vm.kill();
    vm.act(Action::Start).unwrap();
    assert!(ask(socket.path(), "echo new >/tmp/new").ends_with("\nexit 0\n"));
    vm.act(Action::Pause).unwrap();
    let (increment, _) = save(&mut vm, "again-increment", id(&full));
    let everything = save_paused(&mut vm, "again-everything");
    drop(vm);
    let expected = fs::read(everything.0.join(MEMORY_FILE)).unwrap();
    let different = differences(&merged(&full, &[&increment]), &expected);
    assert!(different.len() <= DIFFERENT_PAGES, "{different:?}");
    let mut vm = restore(&increment, &[&full], MemoryLoad::Lazy);
    let answer = run(&mut vm, &socket, "busybox cat /tmp/new; busybox ls /tmp");
    assert!(answer.starts_with("new\n"), "{answer}");
    assert!(!answer.contains("file"), "{answer}");
}

#[test]
#[ignore = "needs a lab host"]
fn an_incremental_snapshot_requires_the_last_snapshot_as_its_parent() {
    let [socket, disk] = ["parent-socket", "parent-disk"].map(ScratchFile::new);
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, _) = vm_with_file(socket.path(), disk.path());
    let full = save_paused(&mut vm, "parent-full");
    let refused = |vm: &mut Vm, name: &str, parent| {
        let files = Directory::new(name).incremental_files(parent);
        let error = vm.save(files).unwrap_err();
        assert_eq!(error.code(), ErrorCode::ChangesUnknown, "{error}");
        assert!(error.fix().is_some());
        assert_eq!(vm.state(), VmState::Paused);
        error.to_string()
    };
    let message = refused(&mut vm, "parent-untracked", id(&full));
    assert!(message.contains("does not track changes"), "{message}");
    drop(vm);

    let mut vm = restore(&full, &[], MemoryLoad::Lazy);
    let (first, _) = save(&mut vm, "parent-first", id(&full));
    let message = refused(&mut vm, "parent-old", id(&full));
    assert!(message.contains(&id(&first).to_string()), "{message}");
    let (second, _) = save(&mut vm, "parent-second", id(&first));
    drop(vm);

    let error = |directory: &Directory, parents: &[&Directory]| {
        let saved = SavedVm::open(&directory.0).unwrap();
        let saved = saved.with_parents(paths_of(parents));
        let error = saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, None);
        let error = error.unwrap_err();
        (error.code(), error.to_string())
    };
    for (parents, missing) in [
        (&[][..], &first),
        (&[&full][..], &first),
        (&[&first][..], &full),
    ] {
        let (code, message) = error(&second, parents);
        assert_eq!(code, ErrorCode::SnapshotParentMissing, "{message}");
        assert!(message.contains(&id(missing).to_string()), "{message}");
    }
    let map: PathBuf = first.0.join(CHANGED_PAGES_FILE);
    let mut bytes = fs::read(&map).unwrap();
    bytes[7] ^= 1;
    fs::write(&map, bytes).unwrap();
    let (code, message) = error(&second, &[&first, &full]);
    assert_eq!(code, ErrorCode::SnapshotDamaged, "{message}");
    assert!(message.contains("changed-pages"), "{message}");
}
