//! Guests whose memory is provided by a memory server.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::num::NonZeroU32;
use std::path::Path;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_memory_protocol::{Client, KilnMessage, MemoryServer, PIECE_SIZE, Part};
use kiln_snapshot::{MEMORY_FILE, WORKING_SET_FILE, WorkingSet};
use kiln_spec::{MemoryLoad, MemorySource, OnReboot, SavedClock, SavedMemory, SpecOverrides};
use kiln_units::ByteSize;
use kiln_vmm::{Action, MemoryState, SavedVm, StopReason, Vm, VmState};

use crate::incremental;
use crate::lazy_restore::{DEADLINE, SUM, vm_with_file, wait_until_stopped};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, restore, save_paused};
use crate::vsock::ask;

/// The time limit for a server.
const TIMEOUT_MS: u32 = 700;

/// Returns the origin for memory from the server at a socket.
pub(crate) fn from_server(socket: &Path, load: MemoryLoad) -> SavedMemory {
    SavedMemory {
        load,
        source: MemorySource::Server,
        socket: Some(socket.to_owned()),
        timeout_ms: NonZeroU32::new(TIMEOUT_MS),
    }
}

/// Serves the memory of one VM in another thread.
pub(crate) fn serve<T: Send + 'static>(
    socket: &Path,
    serve: impl FnOnce(Client) -> T + Send + 'static,
) -> JoinHandle<T> {
    let _ = fs::remove_file(socket);
    let server = MemoryServer::listen(socket).unwrap();
    thread::spawn(move || serve(server.accept().unwrap()))
}

/// Removes the memory file from a snapshot.
fn take_memory(directory: &Directory) -> File {
    let path = directory.0.join(MEMORY_FILE);
    let memory = File::open(&path).unwrap();
    fs::remove_file(path).unwrap();
    memory
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_restored_from_a_server_is_complete() {
    let [socket, disk, memory_socket] =
        ["served-socket", "served-disk", "served-memory"].map(ScratchFile::new);
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, sum) = vm_with_file(socket.path(), disk.path());
    let saved = save_paused(&mut vm, "served");
    drop(vm);
    let memory = take_memory(&saved);
    // The server receives the working set, in complete blocks.
    let working_set = WorkingSet {
        snapshot: incremental::id(&saved),
        read: vec![3..4, 600..601],
        written: vec![5..6, 1100..1101],
    };
    let mut file = File::create(saved.0.join(WORKING_SET_FILE)).unwrap();
    working_set.write(&mut file).unwrap();
    let soon = [0, 1, 2].map(|piece| Part {
        position: piece * PIECE_SIZE,
        size: PIECE_SIZE,
    });
    for load in [MemoryLoad::Lazy, MemoryLoad::Eager] {
        let memory = memory.try_clone().unwrap();
        let server = serve(memory_socket.path(), move |mut client| {
            client.serve(&memory).unwrap()
        });
        let mut vm = restore(&saved, from_server(memory_socket.path(), load));
        assert_eq!(is_restoring(&vm), load == MemoryLoad::Lazy);
        vm.act(Action::Resume).unwrap();
        assert_eq!(ask(socket.path(), SUM), sum);
        // The guest can be saved again, which loads all of its memory.
        vm.act(Action::Pause).unwrap();
        let again = save_paused(&mut vm, "served-again");
        vm.take_events();
        assert_eq!(vm.memory_state(), Some(MemoryState::Resident));
        assert_eq!(vm.is_memory_restored(), load == MemoryLoad::Lazy);
        drop(vm);
        let said = server.join().unwrap();
        assert_eq!(said.last(), Some(&KilnMessage::Complete {}));
        let hint = KilnMessage::Soon {
            ranges: soon.to_vec(),
        };
        assert_eq!(said.first(), Some(&hint));
        let wants = said
            .iter()
            .filter(|message| matches!(message, KilnMessage::Want(_)));
        let pieces = memory_size(&again) / PIECE_SIZE;
        println!("{load:?}: {} wants for {pieces} pieces", wants.count());
        let mut vm = restore(&again, MemoryLoad::Lazy);
        vm.act(Action::Resume).unwrap();
        assert_eq!(ask(socket.path(), SUM), sum);
        assert_eq!(vm.memory_state(), Some(MemoryState::Mapped));
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_working_set_recorded_from_files_is_a_hint_for_a_server() {
    let [socket, disk, memory_socket] =
        ["hint-socket", "hint-disk", "hint-memory"].map(ScratchFile::new);
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, sum) = vm_with_file(socket.path(), disk.path());
    let saved = save_paused(&mut vm, "hint");
    drop(vm);
    // The working set is recorded while the memory is still on the host.
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(socket.path(), SUM), sum);
    let file = File::create(saved.0.join(WORKING_SET_FILE)).unwrap();
    vm.record_working_set(incremental::id(&saved), file)
        .unwrap();
    drop(vm);

    let memory = take_memory(&saved);
    let server = serve(memory_socket.path(), move |mut client| {
        client.serve(&memory).unwrap()
    });
    let mut vm = restore(&saved, from_server(memory_socket.path(), MemoryLoad::Lazy));
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(socket.path(), SUM), sum);
    drop(vm);
    let said = server.join().unwrap();
    let piece = |part: &Part| part.position / PIECE_SIZE;
    let hinted: BTreeSet<u64> = said
        .iter()
        .filter_map(|message| match message {
            KilnMessage::Soon { ranges } => Some(ranges.iter().map(piece)),
            _ => None,
        })
        .flatten()
        .collect();
    let wanted: BTreeSet<u64> = said
        .iter()
        .filter_map(|message| match message {
            KilnMessage::Want(part) => Some(piece(part)),
            _ => None,
        })
        .collect();
    let covered_count = wanted.intersection(&hinted).count();
    println!(
        "{covered_count} of {} wanted pieces were among {} hinted ones",
        wanted.len(),
        hinted.len()
    );
    // The working set of the guest differs slightly in each run.
    assert!(covered_count * 10 >= wanted.len() * 9);
    // The working set is not all of the memory.
    assert!(hinted.len() < 128);
}

/// Returns whether some memory of a VM is still missing.
pub(crate) fn is_restoring(vm: &Vm) -> bool {
    matches!(vm.memory_state(), Some(MemoryState::Restoring { missing }) if missing > ByteSize::ZERO)
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_does_not_need_its_server_after_a_reboot() {
    let [socket, disk, memory_socket] =
        ["restart-socket", "restart-disk", "restart-memory"].map(ScratchFile::new);
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, _) = vm_with_file(socket.path(), disk.path());
    let saved = save_paused(&mut vm, "restart");
    drop(vm);
    let memory = take_memory(&saved);
    let server = serve(memory_socket.path(), move |mut client| {
        client.serve(&memory).unwrap()
    });
    let mut overrides = SpecOverrides::default();
    overrides.lifecycle.on_reboot = Some(OnReboot::Restart);
    let mut saved = SavedVm::open(&saved.0).unwrap();
    saved.override_spec(&overrides).unwrap();
    let memory = from_server(memory_socket.path(), MemoryLoad::Lazy);
    let mut vm = saved.restore(&memory, SavedClock::CatchUp, None).unwrap();
    vm.act(Action::Resume).unwrap();
    let path = socket.path().to_owned();
    // The guest reboots without a response, so the test does not wait for one.
    thread::spawn(move || ask(&path, "busybox reboot -f"));
    let started = Instant::now();
    while vm.reboot_count() == 0 {
        assert!(!vm.is_memory_restored());
        assert!(started.elapsed() < DEADLINE, "the guest does not restart");
        thread::sleep(Duration::from_millis(1));
        vm.take_events();
    }
    assert!(vm.is_memory_restored());
    assert_eq!(vm.memory_state(), Some(MemoryState::Resident));
    let said = server.join().unwrap();
    assert!(!said.contains(&KilnMessage::Complete {}));
}

#[test]
#[ignore = "needs a lab host"]
fn an_incremental_snapshot_does_not_load_unchanged_memory() {
    let [socket, disk, memory_socket] =
        ["changes-socket", "changes-disk", "changes-memory"].map(ScratchFile::new);
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, sum) = vm_with_file(socket.path(), disk.path());
    let full = save_paused(&mut vm, "changes-full");
    drop(vm);
    let memory = File::open(full.0.join(MEMORY_FILE)).unwrap();
    let server = serve(memory_socket.path(), move |mut client| {
        // The VM is dropped before all memory is loaded.
        client.serve(&memory).unwrap()
    });
    let memory = from_server(memory_socket.path(), MemoryLoad::Lazy);
    let saved = SavedVm::open(&full.0).unwrap();
    let mut vm = incremental::restore_tracked(saved, &memory);
    vm.act(Action::Resume).unwrap();
    assert!(ask(socket.path(), "echo new >/tmp/new").ends_with("\nexit 0\n"));
    vm.act(Action::Pause).unwrap();
    let (changes, _) = incremental::save(&mut vm, "changes", incremental::id(&full));
    drop(vm);
    let said = server.join().unwrap();
    assert!(!said.contains(&KilnMessage::Complete {}));

    // The changes can be used without the server.
    let saved = SavedVm::open(&changes.0).unwrap();
    let saved = saved.with_parents(vec![full.0.clone()]);
    let mut vm = incremental::restore_tracked(saved, &SavedMemory::default());
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(socket.path(), SUM), sum);
    assert!(ask(socket.path(), "busybox cat /tmp/new").starts_with("new\n"));
}

/// Returns the size of the memory in a snapshot.
fn memory_size(directory: &Directory) -> u64 {
    let metadata = fs::metadata(directory.0.join(MEMORY_FILE));
    metadata.unwrap().len()
}

#[test]
#[ignore = "needs a lab host"]
fn a_failed_or_unresponsive_server_stops_the_vm() {
    let [socket, disk, memory_socket] =
        ["gone-socket", "gone-disk", "gone-memory"].map(ScratchFile::new);
    fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
    let (mut vm, _) = vm_with_file(socket.path(), disk.path());
    let saved = save_paused(&mut vm, "gone");
    drop(vm);
    for (is_silent, expected) in [(false, "closed the connection"), (true, "did not respond")] {
        let server = serve(memory_socket.path(), move |mut client| {
            client.greet().unwrap();
            // The server exits at the first request, or never responds.
            while client.receive().unwrap().is_some() && is_silent {}
        });
        let mut vm = restore(&saved, from_server(memory_socket.path(), MemoryLoad::Lazy));
        // The VM can stop before the guest runs, because devices also access the memory.
        let has_run = vm.act(Action::Resume).is_ok();
        if has_run {
            let time = wait_until_stopped(&mut vm);
            assert!(time < Duration::from_secs(2), "{time:?}");
        }
        assert_eq!(vm.state(), VmState::Stopped);
        let stop = vm.stop_cause().unwrap();
        assert_eq!(stop.reason, StopReason::Failed);
        let error = stop.error.as_ref().unwrap();
        assert_eq!(error.code(), ErrorCode::MemoryNotServed, "{error}");
        assert!(error.to_string().contains(expected), "{error}");
        server.join().unwrap();
        if has_run {
            // A boot does not need the server.
            vm.act(Action::Start).unwrap();
            assert!(ask(socket.path(), "echo booted").starts_with("booted"));
        }
    }

    let _ = fs::remove_file(memory_socket.path());
    let memory = from_server(memory_socket.path(), MemoryLoad::Lazy);
    let error = SavedVm::open(&saved.0)
        .unwrap()
        .restore(&memory, SavedClock::CatchUp, None);
    assert_eq!(error.unwrap_err().code(), ErrorCode::MemoryNotServed);
}
