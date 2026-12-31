//! Guests whose memory grows and shrinks while they run.

use std::fs::File;
use std::io::pipe;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_memory_protocol::KilnMessage;
use kiln_snapshot::MEMORY_FILE;
use kiln_spec::{BalloonSpec, MemoryLoad, MemorySpec, SerialOutput, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, GuestResourceError, MemoryState, NewSizes, SavedVm, SnapshotProgress, Vm};

use crate::forks::{Console, child, confine, end};
use crate::incremental::{id, restore_tracked, save};
use crate::machine::spec_with_root;
use crate::memory_server::{from_server, is_restoring, serve};
use crate::overlays::start;
use crate::own_process::{fork, has_run_alone};
use crate::snapshots::{Directory, restore, save_paused};
use crate::vsock::ask;

/// The time limit for a request to the guest.
const DEADLINE: Duration = Duration::from_secs(60);

/// Returns a VM with 256 MiB of boot memory and a maximum of 2 GiB, whose guest runs commands.
pub(crate) fn spec_that_grows(files: &Directory) -> (VmSpec, PathBuf) {
    let socket = files.0.join("socket");
    let mut spec = spec_with_root();
    spec.cpu.count = 2;
    spec.memory = MemorySpec {
        size: ByteSize::from_mib(256),
        max: Some(ByteSize::from_gib(2)),
        ..MemorySpec::default()
    };
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.clone()),
        ..VsockSpec::default()
    });
    (spec, socket)
}

/// Requests this memory size from the guest.
pub(crate) fn request(vm: &mut Vm, size: ByteSize) -> Result<(), GuestResourceError> {
    vm.resize(NewSizes {
        memory: Some(size),
        ..NewSizes::default()
    })
}

/// Requests this memory size in MiB from the guest, and waits until it is reached.
#[track_caller]
pub(crate) fn resize(vm: &mut Vm, mebibytes: u32) {
    let size = ByteSize::from_mib(mebibytes);
    request(vm, size).unwrap();
    wait_for_size(vm, mebibytes);
}

/// Requests only the boot memory from the guest, which Linux cannot achieve, and waits until at
/// most 128 MiB of hotplug memory remain.
#[track_caller]
pub(crate) fn shrink(vm: &mut Vm) {
    request(vm, ByteSize::from_mib(256)).unwrap();
    let started = Instant::now();
    while vm.memory_size() > ByteSize::from_mib(384) {
        assert!(started.elapsed() < DEADLINE, "{}", vm.memory_size());
        thread::sleep(Duration::from_millis(1));
    }
}

/// Waits until the guest has reported this memory size in MiB.
#[track_caller]
pub(crate) fn wait_for_size(vm: &mut Vm, mebibytes: u32) {
    let size = ByteSize::from_mib(mebibytes);
    let started = Instant::now();
    while vm.take_resized_memory() != Some(size) {
        assert!(started.elapsed() < DEADLINE, "{}", vm.memory_size());
        thread::sleep(Duration::from_millis(1));
        vm.take_events();
    }
    assert_eq!(vm.memory_size(), size);
    println!("{size} after {:?}", started.elapsed());
}

/// Runs a command in the guest that must succeed. Returns the first word of its output.
#[track_caller]
fn first_word(socket: &Path, command: &str) -> String {
    let output = ask(socket, command);
    assert!(output.ends_with("\nexit 0\n"), "{output}");
    output.split_whitespace().next().unwrap().to_owned()
}

/// Returns `MemTotal` of Linux in MiB, which excludes the memory of the kernel image.
fn total(socket: &Path) -> u32 {
    let kibibytes = "busybox awk '/MemTotal/ { print $2 }' /proc/meminfo";
    first_word(socket, kibibytes).parse::<u32>().unwrap() >> 10
}

/// Fills a file in the guest memory with this number of random MiB. Returns the checksum.
pub(crate) fn fill(socket: &Path, mebibytes: u32) -> String {
    first_word(
        socket,
        &format!(
            "busybox mount -o remount,size=2G /tmp && busybox dd if=/dev/urandom of=/tmp/file \
             bs=1M count={mebibytes} 2>/dev/null && busybox md5sum /tmp/file"
        ),
    )
}

/// Waits until a snapshot is complete. Returns the events of the snapshot.
fn progress_until_saved(vm: &mut Vm) -> Vec<SnapshotProgress> {
    let (started, mut progress) = (Instant::now(), Vec::new());
    loop {
        vm.take_events();
        progress.extend(vm.take_snapshot_progress());
        if let Some(outcome) = vm.take_snapshot_outcome() {
            outcome.unwrap();
            return progress;
        }
        assert!(started.elapsed() < DEADLINE);
        thread::sleep(Duration::from_millis(1));
    }
}

/// Returns the checksum of that file.
pub(crate) fn sum(socket: &Path) -> String {
    first_word(socket, "busybox md5sum /tmp/file")
}

#[test]
#[ignore = "needs a lab host"]
fn the_memory_of_a_guest_grows_and_shrinks() {
    let files = Directory::new("growing-memory");
    let (spec, socket) = spec_that_grows(&files);
    let mut vm = start(spec);
    let at_boot = total(&socket);
    assert!(at_boot <= 256);
    assert_eq!(vm.memory_size(), ByteSize::from_mib(256));

    resize(&mut vm, 1024);
    // Linux adds a memory block before it uses the block, and reports intermediate sizes.
    let started = Instant::now();
    while total(&socket) <= at_boot + 700 {
        assert!(started.elapsed() < DEADLINE, "{}", total(&socket));
    }
    // This file exceeds the boot memory.
    let written = fill(&socket, 320);
    assert_eq!(sum(&socket), written);

    first_word(
        &socket,
        "rm /tmp/file; echo 3 >/proc/sys/vm/drop_caches; echo",
    );
    resize(&mut vm, 384);
    assert!(total(&socket) <= 384);

    for size in [252, 2052] {
        let refused = request(&mut vm, ByteSize::from_mib(size)).unwrap_err();
        assert_eq!(refused.code(), ErrorCode::InvalidValue, "{refused}");
    }
    assert_eq!(vm.spec().memory.size, ByteSize::from_mib(384));

    // The memory size also applies after a reboot.
    vm.kill();
    assert_eq!(vm.memory_size(), ByteSize::from_mib(256));
    vm.act(Action::Start).unwrap();
    wait_for_size(&mut vm, 384);
    // The kernel can crash if it adds memory at the end of its boot, so the init process runs
    // first.
    total(&socket);
    resize(&mut vm, 768);
    resize(&mut vm, 256);
    // Linux cannot free all blocks, because some contain unmovable pages.
    resize(&mut vm, 2048);
    shrink(&mut vm);
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_has_its_hotplug_memory() {
    let files = Directory::new("growing-restored");
    let (spec, socket) = spec_that_grows(&files);
    let mut vm = start(spec);
    resize(&mut vm, 768);
    let written = fill(&socket, 320);
    vm.act(Action::Pause).unwrap();
    let saved = Directory::new("growing-saved");
    vm.save(saved.files()).unwrap();
    let progress = progress_until_saved(&mut vm);
    println!("{progress:?}");
    // A snapshot that takes less than 100 ms has no reports.
    assert!(progress.len() <= 10);
    assert!(progress.is_sorted_by(|one, next| one.written < next.written));
    assert!(progress.windows(2).all(|pair| pair[0].size == pair[1].size));
    // The snapshot excludes memory that the guest has never used.
    let sizes = ByteSize::from_mib(320)..ByteSize::from_mib(700);
    assert!(
        progress
            .iter()
            .all(|progress| sizes.contains(&progress.size))
    );
    // The guest is notified when it resumes.
    request(&mut vm, ByteSize::from_mib(1024)).unwrap();
    let asked = save_paused(&mut vm, "growing-asked");
    drop(vm);
    for (saved, size, load) in [
        (&saved, 768, MemoryLoad::Eager),
        (&saved, 768, MemoryLoad::Lazy),
        (&asked, 1024, MemoryLoad::Lazy),
    ] {
        let mut vm = restore(saved, load);
        assert_eq!(vm.memory_size(), ByteSize::from_mib(768));
        assert_eq!(vm.spec().memory.size, ByteSize::from_mib(size));
        vm.act(Action::Resume).unwrap();
        if size != 768 {
            wait_for_size(&mut vm, size);
        }
        assert_eq!(sum(&socket), written);
        resize(&mut vm, 1536);
        resize(&mut vm, 1024);
        assert_eq!(sum(&socket), written);
        vm.kill();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_memory_server_serves_only_plugged_memory() {
    let files = Directory::new("growing-served");
    let (spec, socket) = spec_that_grows(&files);
    let mut vm = start(spec);
    resize(&mut vm, 512);
    // On shrinking, Linux may move this file into the 256 MiB of boot memory, the only memory for
    // allocations of the kernel itself. With 200 MiB, the kernel sometimes panicked for lack of it.
    let written = fill(&socket, 100);
    vm.act(Action::Pause).unwrap();
    let saved = save_paused(&mut vm, "growing-served-saved");
    drop(vm);
    let memory = File::open(saved.0.join(MEMORY_FILE)).unwrap();
    let memory_socket = files.0.join("memory");
    let server = serve(&memory_socket, move |mut client| {
        client.serve(&memory).unwrap()
    });
    let mut vm = restore(&saved, from_server(&memory_socket, MemoryLoad::Lazy));
    let size = ByteSize::from_mib(512);
    // Kiln itself may have loaded some pages already.
    let state = vm.memory_state().unwrap();
    assert!(
        matches!(state, MemoryState::Restoring { missing } if missing <= size),
        "{state:?}"
    );
    vm.act(Action::Resume).unwrap();
    // The guest receives blocks that the server does not know, and returns others that were not
    // loaded yet.
    resize(&mut vm, 768);
    assert_eq!(sum(&socket), written);
    // The file must be unchanged, even if Linux has moved its pages.
    shrink(&mut vm);
    resize(&mut vm, 640);
    assert_eq!(sum(&socket), written);
    assert!(is_restoring(&vm));
    drop(vm);
    let said = server.join().unwrap();
    let last = said.iter().filter_map(|said| match said {
        KilnMessage::Want(part) => Some(part.position + part.size),
        _ => None,
    });
    let last = last.max().expect("a request for memory");
    assert!(last <= size.as_u64(), "{last}");
}

#[test]
#[ignore = "needs a lab host"]
fn an_incremental_snapshot_contains_changes_of_hotplug_memory() {
    let files = Directory::new("growing-tracked");
    let (mut spec, socket) = spec_that_grows(&files);
    spec.memory.track_changes = true;
    let mut vm = start(spec);
    resize(&mut vm, 512);
    fill(&socket, 200);
    vm.act(Action::Pause).unwrap();
    let full = save_paused(&mut vm, "growing-full");
    vm.act(Action::Resume).unwrap();
    // Some of the blocks are removed, and return with other contents.
    first_word(&socket, "rm /tmp/file; echo");
    resize(&mut vm, 256);
    resize(&mut vm, 768);
    let written = fill(&socket, 320);
    vm.act(Action::Pause).unwrap();
    let (changes, _) = save(&mut vm, "growing-changes", id(&full));
    drop(vm);

    let saved = SavedVm::open(&changes.0).unwrap();
    let saved = saved.with_parents(vec![full.0.clone()]);
    let mut vm = restore_tracked(saved, &MemoryLoad::Lazy.into());
    vm.act(Action::Resume).unwrap();
    assert_eq!(sum(&socket), written);
    assert_eq!(vm.memory_size(), ByteSize::from_mib(768));
}

#[test]
#[ignore = "needs a lab host"]
fn a_child_has_the_hotplug_memory_of_its_parent() {
    const SCRIPT: &str = "busybox mount -t proc proc /proc; echo READY; \
        until [ $(busybox awk '/MemTotal/ { print $2 }' /proc/meminfo) -gt 400000 ]; \
        do busybox usleep 10000; done; \
        busybox mount -t tmpfs -o size=400M tmpfs /tmp; \
        busybox dd if=/dev/urandom of=/tmp/file bs=1M count=200 2>/dev/null; \
        while true; do echo SUM $(busybox md5sum /tmp/file); done";
    if has_run_alone() {
        return;
    }
    let files = Directory::new("growing-forked");
    let (mut spec, _) = spec_that_grows(&files);
    spec.vsock = None;
    spec.serial.output = SerialOutput::default();
    spec.lifecycle.forkable = true;
    // The quotes are for the kernel, which does not support nested ones.
    let script = SCRIPT.replace('"', "'");
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{script}\""));
    let (mut console, output) = Console::new();
    let mut vm = Vm::new(spec, Some(output)).unwrap();
    vm.act(Action::Start).unwrap();
    console.after("READY");
    resize(&mut vm, 512);
    let written = console.after("SUM ");

    let (end_reader, end_writer) = pipe().unwrap();
    let (mut of_child, child_files) = Console::new();
    let (children, vm) = thread::spawn(move || {
        confine(&vm);
        let child = child("child", child_files, end_reader.into());
        let forked = fork(&mut vm, vec![child], Vec::new()).unwrap();
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (children, vm)
    })
    .join()
    .unwrap();
    for _ in 0..3 {
        assert_eq!(of_child.after("SUM "), written);
        assert_eq!(console.after("SUM "), written);
    }
    drop(vm);
    assert_eq!(of_child.after("SUM "), written);
    end(children, end_writer);
}

#[test]
#[ignore = "needs a lab host"]
fn several_sizes_change_atomically() {
    let files = Directory::new("growing-together");
    let (mut spec, _) = spec_that_grows(&files);
    spec.balloon = Some(BalloonSpec::default());
    let mut vm = Vm::new(spec.clone(), None).unwrap();
    let sizes = |memory: u32, balloon: u32| NewSizes {
        memory: Some(ByteSize::from_mib(memory)),
        balloon: Some(ByteSize::from_mib(balloon)),
        ..NewSizes::default()
    };
    for refused in [sizes(512, 600), sizes(3000, 100)] {
        assert!(vm.resize(refused).is_err());
        assert_eq!(vm.spec().memory, spec.memory);
        assert_eq!(vm.balloon_state().unwrap().target, ByteSize::ZERO);
    }
    // This size exceeds the maximum of the guest.
    vm.resize(sizes(512, 300)).unwrap();
    assert_eq!(vm.balloon_state().unwrap().target, ByteSize::from_mib(300));
    assert!(request(&mut vm, ByteSize::from_mib(256)).is_err());
}

#[test]
#[ignore = "needs a lab host"]
fn memory_without_a_maximum_cannot_grow() {
    let files = Directory::new("growing-fixed");
    let (mut spec, _) = spec_that_grows(&files);
    spec.memory.max = None;
    let mut vm = Vm::new(spec, None).unwrap();
    request(&mut vm, ByteSize::from_mib(256)).unwrap();
    let refused = request(&mut vm, ByteSize::from_mib(512)).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::InvalidValue);
    assert!(refused.to_string().contains("memory.max"), "{refused}");
}
