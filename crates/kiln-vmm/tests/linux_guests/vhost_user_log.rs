//! Operations that need the memory writes of vhost-user back ends: snapshots of a running guest,
//! incremental snapshots, reclaim and migration.
//!
//! The guest reads a disk of the back end again and again. The back end writes the data to the page
//! cache of the guest, without KVM and without Kiln. The guest then computes the checksum of the
//! cache, so an outdated page results in another checksum.

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_units::ByteSize;
use kiln_vhost_user::{Service, TestBackEnd};
use kiln_vmm::{Action, MigrationTarget, SavedVm, Vm, VmState};
use serde_json::json;

use crate::confined_vm::wait_for;
use crate::hotplug::{LIST_DISKS, NO_DISKS, hotplug_spec, start as start_confined};
use crate::incremental::{id, restore_tracked};
use crate::migration::migrate;
use crate::reclaim::silent_balloon;
use crate::snapshots::{Directory, outcome, restore_with};
use crate::vhost_user::{DISK_SIZE, FEATURES, device, spec, start};
use crate::vhost_user_hotplug::{add, connect, extra};
use crate::vsock::ask;

/// The features of a back end that can log its writes (`VHOST_F_LOG_ALL`).
pub(crate) const LOGGING: u64 = FEATURES | 1 << 26;

/// Reads the disk `/dev/vdb` in the background until the end of the VM. Each round appends a
/// checksum to a file. The noise reuses the pages of the previous round.
const READ_AND_CHECK: &str = "(while true; do echo 3 >/proc/sys/vm/drop_caches; \
    busybox dd if=/dev/urandom of=/tmp/noise bs=1M count=8 2>/dev/null; busybox rm /tmp/noise; \
    busybox cat /dev/vdb >/dev/null; busybox md5sum </dev/vdb; done) >/tmp/sums \
    2>/dev/null </dev/null &";

/// Returns a disk whose pages all differ.
fn numbered_disk() -> Service {
    let content = (0..DISK_SIZE).map(|position| {
        let [low, high, ..] = (position / 4096).to_le_bytes();
        if position % 2 == 0 { low } else { high }
    });
    Service::Disk(Arc::new(Mutex::new(content.collect())))
}

/// Waits for more rounds of [`READ_AND_CHECK`], and checks that all checksums are identical.
#[track_caller]
fn check_sums(socket: &Path) {
    let more = "n=$(busybox wc -l </tmp/sums); \
        while [ $(busybox wc -l </tmp/sums) -lt $((n + 3)) ]; do busybox usleep 10000; done; \
        busybox sort -u /tmp/sums | busybox wc -l";
    assert_eq!(ask(socket, more), "1\n\nexit 0\n");
}

/// Saves a running VM, which continues to run in the meantime.
fn save_running(vm: &mut Vm, directory: &Directory, parent: Option<&Directory>) {
    let files = match parent {
        Some(parent) => directory.incremental_files(id(parent)),
        None => directory.files(),
    };
    vm.save(files).unwrap();
    assert_eq!(vm.state(), VmState::Running);
    outcome(vm).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_live_snapshot_contains_the_writes_of_a_back_end() {
    let files = Directory::new("vhost-user-live");
    let path = files.0.join("disk");
    let service = numbered_disk();
    let _back_end = TestBackEnd::start(&path, service, LOGGING);
    let (spec, socket) = spec(&files, device("block", &path));
    let mut vm = start(spec);
    ask(&socket, READ_AND_CHECK);
    check_sums(&socket);
    let snapshots = ["vhost-user-live-0", "vhost-user-live-1"].map(Directory::new);
    for snapshot in &snapshots {
        save_running(&mut vm, snapshot, None);
        check_sums(&socket);
    }
    vm.kill();
    drop(vm);
    for snapshot in &snapshots {
        let mut vm = restore_with(snapshot, json!({})).unwrap();
        vm.act(Action::Resume).unwrap();
        check_sums(&socket);
        vm.kill();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn incremental_snapshots_contain_the_writes_of_a_back_end() {
    let files = Directory::new("vhost-user-tracked");
    let path = files.0.join("disk");
    let service = numbered_disk();
    let back_end = TestBackEnd::start(&path, service.clone(), LOGGING);
    let (mut spec, socket) = spec(&files, device("block", &path));
    spec.memory.track_changes = true;
    let mut vm = start(spec);
    ask(&socket, READ_AND_CHECK);
    check_sums(&socket);
    let full = Directory::new("vhost-user-full");
    save_running(&mut vm, &full, None);
    check_sums(&socket);
    let first = Directory::new("vhost-user-first");
    save_running(&mut vm, &first, Some(&full));
    // After a loss, all pages are in the next snapshot.
    drop(back_end);
    let _back_end = TestBackEnd::start(&path, service, LOGGING);
    check_sums(&socket);
    let second = Directory::new("vhost-user-second");
    save_running(&mut vm, &second, Some(&first));
    vm.kill();
    drop(vm);

    let chain = [&full, &first, &second];
    for count in 1..=chain.len() {
        let saved = SavedVm::open(&chain[count - 1].0).unwrap();
        let parents = chain[..count - 1].iter().map(|parent| parent.0.clone());
        let saved = saved.with_parents(parents.collect());
        let mut vm = restore_tracked(saved, &kiln_spec::MemoryLoad::Lazy.into());
        vm.act(Action::Resume).unwrap();
        check_sums(&socket);
        // The log is active from the restore on.
        let next = Directory::new("vhost-user-next");
        vm.act(Action::Pause).unwrap();
        vm.save(next.incremental_files(id(chain[count - 1])))
            .unwrap();
        outcome(&mut vm).unwrap();
        vm.kill();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_that_tracks_changes_needs_back_ends_with_a_log() {
    let files = Directory::new("vhost-user-no-log");
    let path = files.0.join("disk");
    let back_end = TestBackEnd::start(&path, numbered_disk(), FEATURES);
    let (mut spec, _) = spec(&files, device("block", &path));
    spec.memory.track_changes = true;
    let refused = Vm::new(spec, None).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::BackEndNotUsable, "{refused}");

    let (mut spec, socket) = hotplug_spec(&files);
    spec.memory.shared = true;
    spec.memory.track_changes = true;
    let vm = start_confined(spec);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
    let refused = add(&vm, extra(&path), connect(&path)).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::BackEndNotUsable, "{refused}");
    drop(back_end);

    // A device that is added after a snapshot logs its writes for the next one.
    let _back_end = TestBackEnd::start(&path, numbered_disk(), LOGGING);
    let full = Directory::new("vhost-user-no-log-full");
    let target = full.files();
    vm.call(|vm| vm.save(target)).unwrap();
    vm.wait_for_snapshot();
    add(&vm, extra(&path), connect(&path)).unwrap();
    wait_for(&socket, LIST_DISKS, "vdb");
    ask(&socket, READ_AND_CHECK);
    check_sums(&socket);
    let changes = Directory::new("vhost-user-no-log-changes");
    let target = changes.incremental_files(id(&full));
    vm.call(|vm| vm.save(target)).unwrap();
    vm.wait_for_snapshot();
    drop(vm);

    let saved = SavedVm::open(&changes.0).unwrap();
    let saved = saved.with_parents(vec![full.0.clone()]);
    let mut vm = restore_tracked(saved, &kiln_spec::MemoryLoad::Lazy.into());
    vm.act(Action::Resume).unwrap();
    check_sums(&socket);
}

#[test]
#[ignore = "needs a lab host"]
fn a_reclaim_keeps_the_writes_of_a_back_end() {
    let files = Directory::new("vhost-user-reclaim");
    let path = files.0.join("disk");
    let _back_end = TestBackEnd::start(&path, numbered_disk(), LOGGING);
    let (mut spec, socket) = spec(&files, device("block", &path));
    spec.balloon = Some(silent_balloon());
    let mut vm = start(spec);
    ask(&socket, READ_AND_CHECK);
    check_sums(&socket);
    let started = Instant::now();
    let mut largest = ByteSize::ZERO;
    while started.elapsed() < Duration::from_secs(3) {
        largest = largest.max(vm.reclaim_free_memory().unwrap());
        thread::sleep(Duration::from_millis(50));
    }
    assert!(largest > ByteSize::ZERO);
    check_sums(&socket);
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_moves_to_another_back_end() {
    let files = Directory::new("vhost-user-moved");
    let [path, other, vsock] = ["disk", "other", "second"].map(|name| files.0.join(name));
    let service = numbered_disk();
    let _back_end = TestBackEnd::start(&path, service.clone(), LOGGING);
    let _other_back_end = TestBackEnd::start(&other, service, LOGGING);
    let (spec, socket) = spec(&files, device("block", &path));
    let mut source = start(spec);
    ask(&socket, READ_AND_CHECK);
    check_sums(&socket);
    let missing = json!({
        "vsock": { "socket": vsock },
        "vhost_user": { "vhost0": { "socket": files.0.join("nobody") } },
    });
    let (sent, refused) = migrate(&mut source, missing);
    assert_eq!(sent, Err(ErrorCode::MigrationRefused));
    assert_eq!(refused.unwrap_err().code(), ErrorCode::BackEndNotUsable);
    check_sums(&socket);

    let moved = json!({
        "vsock": { "socket": vsock },
        "vhost_user": { "vhost0": { "socket": other } },
    });
    let (sent, arrived) = migrate(&mut source, moved);
    assert_eq!(sent, Ok(()));
    let _destination = arrived.unwrap();
    check_sums(&vsock);
}

#[test]
#[ignore = "needs a lab host"]
fn a_migration_needs_back_ends_with_a_log() {
    let files = Directory::new("vhost-user-unmoved");
    let path = files.0.join("disk");
    let _back_end = TestBackEnd::start(&path, numbered_disk(), FEATURES);
    let (spec, socket) = spec(&files, device("block", &path));
    let mut vm = start(spec);
    let (source, _destination) = UnixStream::pair().unwrap();
    let source = OwnedFd::from(source).into();
    let target = MigrationTarget::new(source, Duration::from_secs(1)).unwrap();
    let refused = vm.save(target).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::MigrationNotSupported);
    assert_eq!(ask(&socket, "echo runs"), "runs\n\nexit 0\n");
}
