//! Migrations of guests that change their hotplug memory meanwhile.
//!
//! The destination knows the plugged memory from the start of the migration. Without the refusal of
//! changes, each of these migrations fails, so a guest could prevent all of them.

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use kiln_spec::{MemoryLoad, OnReboot};
use kiln_units::ByteSize;
use kiln_vmm::{Action, MigrationTarget, SavedVm, SnapshotError, Vm};

use crate::growing_memory::{fill, request, resize, shrink, spec_that_grows, sum, wait_for_size};
use crate::incremental::{id, restore_tracked, save};
use crate::migration::{
    LONG_PAUSE, connection, migrate, migrate_during, moved, receive, slow_connection,
};
use crate::overlays::start;
use crate::snapshots::{Directory, outcome, save_paused};
use crate::vsock::ask;

/// The time in which a guest must repeat a refused request. Without a notification, Linux repeats
/// it after 50 s.
const REPETITION: Duration = Duration::from_secs(30);

/// Requests a size from the guest during a migration. Returns the size of its memory a while later.
fn request_in_vain(vm: &mut Vm, mebibytes: u32) -> ByteSize {
    request(vm, ByteSize::from_mib(mebibytes)).unwrap();
    // Otherwise, the guest needs a few milliseconds.
    thread::sleep(Duration::from_millis(500));
    vm.memory_size()
}

/// Waits until the guest has a size, without the timer of Linux.
fn wait_for_repetition(vm: &mut Vm, mebibytes: u32) {
    let started = Instant::now();
    wait_for_size(vm, mebibytes);
    assert!(started.elapsed() < REPETITION, "{:?}", started.elapsed());
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_moves_before_its_memory_changes() {
    let files = Directory::new("resized-migration");
    let (spec, first) = spec_that_grows(&files);
    let second = files.0.join("second");
    let mut source = start(spec);
    resize(&mut source, 512);
    let written = fill(&first, 100);
    let mut size = ByteSize::ZERO;
    let (sent, arrived) = migrate_during(&mut source, moved(&second), |vm| {
        size = request_in_vain(vm, 768);
    });
    assert_eq!(size, ByteSize::from_mib(512));
    assert_eq!(sent, Ok(()));
    let mut destination = arrived.unwrap();
    wait_for_repetition(&mut destination, 768);
    assert_eq!(sum(&second), written);
}

/// The first snapshot has content for the blocks that the guest unplugs before the second one.
#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_without_its_earlier_memory_moves() {
    let files = Directory::new("shrunk-migration");
    let (mut spec, first) = spec_that_grows(&files);
    spec.memory.track_changes = true;
    let mut vm = start(spec);
    resize(&mut vm, 1024);
    fill(&first, 600);
    vm.act(Action::Pause).unwrap();
    let full = save_paused(&mut vm, "shrunk-full");
    vm.act(Action::Resume).unwrap();
    ask(&first, "rm /tmp/file; echo 3 >/proc/sys/vm/drop_caches");
    shrink(&mut vm);
    let written = fill(&first, 50);
    vm.act(Action::Pause).unwrap();
    let (changes, _) = save(&mut vm, "shrunk-changes", id(&full));
    drop(vm);
    for (load, name) in [(MemoryLoad::Lazy, "lazy"), (MemoryLoad::Eager, "eager")] {
        let saved = SavedVm::open(&changes.0).unwrap();
        let saved = saved.with_parents(vec![full.0.clone()]);
        let mut source = restore_tracked(saved, &load.into());
        source.act(Action::Resume).unwrap();
        let second = files.0.join(name);
        let (sent, arrived) = migrate(&mut source, moved(&second));
        assert_eq!(sent, Ok(()), "{name}");
        let _destination = arrived.unwrap();
        assert_eq!(sum(&second), written);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_changes_its_memory_after_a_cancelled_migration() {
    let files = Directory::new("resized-cancelled");
    let (spec, socket) = spec_that_grows(&files);
    let mut vm = start(spec);
    resize(&mut vm, 512);
    let written = fill(&socket, 100);
    let (target, _connection) = connection(LONG_PAUSE);
    vm.save(target).unwrap();
    assert_eq!(request_in_vain(&mut vm, 768), ByteSize::from_mib(512));
    vm.cancel_snapshot();
    wait_for_repetition(&mut vm, 768);
    assert_eq!(sum(&socket), written);
}

#[test]
#[ignore = "needs a lab host"]
fn a_reboot_ends_a_migration() {
    let files = Directory::new("rebooted-migration");
    let (mut spec, first) = spec_that_grows(&files);
    spec.lifecycle.on_reboot = OnReboot::Restart;
    let mut source = start(spec);
    resize(&mut source, 512);
    fill(&first, 100);

    // The first pass takes several seconds, so the guest reboots during it.
    let (relayed, connection) = UnixStream::pair().unwrap();
    let slow = OwnedFd::from(slow_connection(relayed, 0, Duration::from_millis(5)));
    let target = MigrationTarget::new(slow.into(), LONG_PAUSE).unwrap();
    let overrides = moved(&files.0.join("second"));
    let destination = thread::spawn(|| receive(connection, overrides));
    source.save(target).unwrap();
    // The guest reboots without a response, so the test does not wait for one.
    let socket = first.clone();
    thread::spawn(move || ask(&socket, "busybox reboot -f"));
    let error = outcome(&mut source).unwrap_err();
    assert!(matches!(error, SnapshotError::Interrupted), "{error}");
    destination.join().unwrap().unwrap_err();
    assert_eq!(source.reboot_count(), 1);
    // The memory of the guest can change again.
    wait_for_repetition(&mut source, 512);
    resize(&mut source, 768);
}
