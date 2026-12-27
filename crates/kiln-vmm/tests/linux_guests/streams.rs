//! Snapshots through pipes.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{PipeReader, PipeWriter, Read, pipe};
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_snapshot::{DiskContents, SnapshotId, receive_snapshot};
use kiln_spec::{MemoryLoad, SavedClock, SpecOverrides};
use kiln_vmm::{
    Action, PassedFiles, Provisions, RestoreError, SavedVm, SnapshotTarget, StreamTarget, Vm,
    VmState,
};
use serde_json::{Value, json};

use crate::lazy_restore::SUM;
use crate::overlays::{empty_disk, serving, start};
use crate::saved_disks::{DISK, change, content, temporary};
use crate::snapshots::{Directory, outcome};
use crate::vsock::ask;

/// The path of the stream in a spec.
const STREAM: &str = "/dev/fd/5";

/// Returns the target for a snapshot with these disks.
fn target(output: PipeWriter, parent: Option<SnapshotId>, disks: &[&str]) -> SnapshotTarget {
    SnapshotTarget::Stream(StreamTarget {
        output: OwnedFd::from(output).into(),
        preamble: Vec::new(),
        parent,
        disks: disks.iter().copied().map(str::to_owned).collect(),
    })
}

/// Restores a VM directly from a pipe, and resumes it.
fn restore(input: PipeReader, overrides: Value) -> Result<Vm, RestoreError> {
    let files: PassedFiles = [(5, input.into())].into_iter().collect();
    let mut saved = SavedVm::open_passed(Path::new(STREAM), &files)?;
    let overrides = SpecOverrides::from_value(overrides).unwrap();
    saved.override_spec(&overrides).unwrap();
    let provisions = Provisions {
        files,
        ..Provisions::default()
    };
    let mut vm = saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, provisions)?;
    vm.act(Action::Resume).unwrap();
    Ok(vm)
}

/// Writes a file in the guest memory. Returns its checksum.
fn fill_memory(socket: &Path) -> String {
    let command = "busybox dd if=/dev/urandom of=/tmp/file bs=1M count=20 2>/dev/null";
    ask(socket, command);
    ask(socket, SUM)
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_and_its_disk_are_restored_from_a_pipe() {
    let base = empty_disk("piped-base");
    let directory = Directory::new("piped");
    let at = |name: &str| directory.0.join(name);
    fs::create_dir(at("overlays")).unwrap();
    let mut vm = start(temporary(base.path(), &at("overlays"), &at("first")));
    let sum = fill_memory(&at("first"));
    change(&at("first"), "earlier");

    let (reader, writer) = pipe().unwrap();
    let started = Instant::now();
    vm.save(target(writer, None, &[DISK])).unwrap();
    let overrides = json!({ "name": "second", "vsock": { "socket": at("second") } });
    let _restored = restore(reader, overrides).unwrap();
    println!("restored through a pipe in {:?}", started.elapsed());
    let description = outcome(&mut vm).unwrap();
    assert_eq!(description.disks[0].contents, DiskContents::Full);
    assert_eq!(vm.state(), VmState::Running);

    // Each guest has its own disk and memory.
    change(&at("first"), "goes_on");
    assert_eq!(content(&at("second")), "earlier");
    assert_eq!(ask(&at("second"), SUM), sum);
    change(&at("second"), "changed");
    assert_eq!(content(&at("first")), "goes_on");
    // The contents of the disk are in an unnamed file.
    assert_eq!(fs::read_dir(at("overlays")).unwrap().count(), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn received_directories_form_a_chain() {
    let base = empty_disk("received-base");
    let directory = Directory::new("received");
    let socket = directory.0.join("socket");
    let mut vm = start(temporary(base.path(), &directory.0, &socket));
    let snapshots = ["received-1", "received-2"].map(Directory::unmade);
    let mut parent = None;
    let mut sum = String::new();
    for (snapshot, text) in snapshots.iter().zip(["first__", "second_"]) {
        sum = fill_memory(&socket);
        change(&socket, text);
        let (reader, writer) = pipe().unwrap();
        vm.save(target(writer, parent, &[DISK])).unwrap();
        let received = receive_snapshot(reader, &snapshot.0).unwrap();
        let sent = outcome(&mut vm).unwrap();
        assert_eq!(received, sent);
        assert_eq!(sent.parent, parent);
        parent = Some(sent.id);
    }
    drop(vm);
    let _ = fs::remove_file(&socket);

    let [first, second] = snapshots;
    let saved = SavedVm::open(&second.0).unwrap();
    let saved = saved.with_parents(vec![first.0.clone()]);
    let restored = saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, None);
    let mut vm = restored.unwrap();
    vm.act(Action::Resume).unwrap();
    assert_eq!(content(&socket), "second_");
    assert_eq!(ask(&socket, SUM), sum);
}

#[test]
#[ignore = "needs a lab host"]
fn an_inactive_reader_cannot_block_the_vm() {
    let base = empty_disk("unread-base");
    let directory = Directory::new("unread");
    let socket = directory.0.join("socket");
    let mut vm = start(temporary(base.path(), &directory.0, &socket));
    let (mut reader, writer) = pipe().unwrap();
    let kept = writer.try_clone().unwrap();
    vm.save(target(writer, None, &[DISK])).unwrap();
    // The pipe is full when this byte is read.
    reader.read_exact(&mut [0]).unwrap();
    assert!(vm.take_snapshot_outcome().is_none());
    vm.cancel_snapshot();
    assert_eq!(vm.state(), VmState::Running);
    change(&socket, "goes_on");

    // The loader thread is available again.
    let started = Instant::now();
    let (other_reader, writer) = pipe().unwrap();
    drop(other_reader);
    vm.save(target(writer, None, &[DISK])).unwrap();
    let error = outcome(&mut vm).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotNotWritten, "{error}");
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(vm.state(), VmState::Running);
    change(&socket, "goes__on");

    // The data before the cancellation is not a valid snapshot.
    drop(kept);
    let received = Directory::unmade("unread-received");
    receive_snapshot(reader, &received.0).unwrap_err();
    assert!(!received.0.exists());
}

#[test]
#[ignore = "needs a lab host"]
fn a_stream_that_is_not_restorable_is_refused() {
    let base = empty_disk("refused-base");
    let directory = Directory::new("refused");
    let at = |name: &str| directory.0.join(name);
    let mut spec = serving(base.path(), &at("overlay"), &at("socket"));
    spec.memory.track_changes = true;
    let mut vm = start(spec);
    let null = File::options().write(true).open("/dev/null").unwrap();
    let error = vm.save(StreamTarget {
        output: null,
        preamble: Vec::new(),
        parent: None,
        disks: BTreeSet::new(),
    });
    let error = error.unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotNotWritten, "{error}");
    vm.act(Action::Pause).unwrap();

    // A disk with a persistent overlay, and then an incremental snapshot.
    let mut parent = None;
    for disks in [&[DISK][..], &[]] {
        let (reader, writer) = pipe().unwrap();
        vm.save(target(writer, parent, disks)).unwrap();
        let file = at("stream");
        let received = {
            let mut stream = Vec::new();
            { reader }.read_to_end(&mut stream).unwrap();
            stream
        };
        parent = Some(outcome(&mut vm).unwrap().id);
        fs::write(&file, &received).unwrap();
        let restore = || {
            let saved = SavedVm::open(&file)?;
            saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, None)
        };
        let error = restore().unwrap_err();
        assert_eq!(error.code(), ErrorCode::StreamNotRestorable, "{error}");
        fs::write(&file, &received[..100]).unwrap();
        let error = restore().unwrap_err();
        assert_eq!(error.code(), ErrorCode::SnapshotDamaged, "{error}");
    }
    let error = SavedVm::open(base.path()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotNotRead, "{error}");
}
