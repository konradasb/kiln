//! Live migration between two VMs of this process.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_spec::{DiskSpec, NetworkSpec, RateLimitSpec, SpecOverrides, VmSpec};
use kiln_units::ByteSize;
use kiln_vmm::{
    Action, ArrivingVm, Limited, MigrationTarget, Provisions, RestoreError, StopReason, Vm, VmState,
};
use serde_json::{Value, json};

use crate::confined_vm::wait_for;
use crate::hotplug::{LIST_DISKS, disk_with, first_line, hotplug_spec};
use crate::lazy_restore::SUM;
use crate::network_block_device::NetworkBlockDevice;
use crate::network_namespace::{enter, ip};
use crate::overlays::{empty_disk, serving, start};
use crate::saved_disks::{change, content, temporary};
use crate::shares::wait_until;
use crate::snapshots::{Directory, outcome};
use crate::vsock::ask;

/// A maximum pause that no test exceeds.
pub(crate) const LONG_PAUSE: Duration = Duration::from_secs(60);

/// Returns both ends of a connection: the target for the source, and the other end.
pub(crate) fn connection(max_pause: Duration) -> (MigrationTarget, UnixStream) {
    let (source, destination) = UnixStream::pair().unwrap();
    let source = OwnedFd::from(source).into();
    (
        MigrationTarget::new(source, max_pause).unwrap(),
        destination,
    )
}

/// Receives a VM with these overrides.
pub(crate) fn receive(connection: UnixStream, overrides: Value) -> Result<Vm, RestoreError> {
    let mut arriving = ArrivingVm::receive(OwnedFd::from(connection).into())?;
    let overrides = SpecOverrides::from_value(overrides).unwrap();
    arriving.override_spec(overrides).unwrap();
    let arrived = arriving.take(Provisions::default())?;
    Ok(arrived.go_on().unwrap())
}

/// The results of both sides of a migration.
pub(crate) type Outcomes = (Result<(), ErrorCode>, Result<Vm, RestoreError>);

/// Migrates a VM to another one of this process.
pub(crate) fn migrate(vm: &mut Vm, overrides: Value) -> Outcomes {
    migrate_during(vm, overrides, |_| {})
}

/// Migrates a VM like [`migrate`], and calls `change` during the copy of the memory.
pub(crate) fn migrate_during(
    vm: &mut Vm,
    overrides: Value,
    change: impl FnOnce(&mut Vm),
) -> Outcomes {
    let (target, connection) = connection(LONG_PAUSE);
    thread::scope(|scope| {
        let destination = scope.spawn(|| receive(connection, overrides));
        vm.save(target).unwrap();
        change(vm);
        let sent = outcome(vm).map(|_| ()).map_err(|error| error.code());
        (sent, destination.join().unwrap())
    })
}

/// Returns the overrides for a VM with this vsock socket.
pub(crate) fn moved(socket: &Path) -> Value {
    json!({ "vsock": { "socket": socket } })
}

/// Writes a file in the guest memory. Returns its checksum.
fn fill_memory(socket: &Path) -> String {
    ask(
        socket,
        "busybox dd if=/dev/urandom of=/tmp/file bs=1M count=20 2>/dev/null",
    );
    ask(socket, SUM)
}

/// Returns a spec with a writable disk at this path, and no overlay.
fn with_disk(disk: &Path, socket: &Path) -> VmSpec {
    let mut spec = serving(disk, Path::new("/unused"), socket);
    spec.disks[1].overlay = None;
    spec
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_guest_moves_with_its_memory_and_disk() {
    let disk = empty_disk("migrated");
    let directory = Directory::new("migrated-vm");
    let at = |name: &str| directory.0.join(name);
    let mut source = start(with_disk(disk.path(), &at("first")));
    let sum = fill_memory(&at("first"));
    change(&at("first"), "earlier");

    let started = Instant::now();
    let (sent, arrived) = migrate(&mut source, moved(&at("second")));
    println!("migrated in {:?}", started.elapsed());
    assert_eq!(sent, Ok(()));
    let destination = arrived.unwrap();
    assert_eq!(source.state(), VmState::Stopped);
    let cause = source.stop_cause().unwrap();
    assert_eq!(cause.reason, StopReason::Migrated);
    assert_eq!(destination.state(), VmState::Running);
    assert_eq!(ask(&at("second"), SUM), sum);
    assert_eq!(content(&at("second")), "earlier");
    change(&at("second"), "goes_on");
    assert_eq!(content(&at("second")), "goes_on");
    // The source must not run the guest a second time.
    source.act(Action::Start).unwrap_err();
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_moves_while_its_devices_change() {
    let files = Directory::new("changed-migration");
    let (mut spec, first) = hotplug_spec(&files);
    let second = files.0.join("second");
    let disks = [("leaving", "FIRST"), ("staying", "OTHER")];
    let disks = disks.map(|(name, text)| DiskSpec::new(disk_with(&files, name, text)));
    spec.disks.extend(disks);
    let mut source = start(spec);
    wait_for(&first, LIST_DISKS, "vdb\nvdc\n");

    // This thread processes the release only during the migration, so the outline has the disk.
    source.request_disk_removal("disk1").unwrap();
    wait_for(&first, LIST_DISKS, "vdc\n");
    // The guest ejects the device a moment after its driver has released the disk.
    ask(&first, "busybox sleep 1");
    assert_eq!(source.spec().disks.len(), 3);
    let limit = RateLimitSpec {
        operations: Some(10_000),
        ..RateLimitSpec::default()
    };
    let (sent, arrived) = migrate_during(&mut source, moved(&second), |vm| {
        let disk = Limited::Disk("disk2".to_owned());
        vm.change_limit(&disk, limit).unwrap();
    });
    assert_eq!(sent, Ok(()));
    // The source keeps the device until the end, and the destination then removes it.
    let mut destination = arrived.unwrap();
    destination.take_events();
    let [_, staying] = &*destination.spec().disks else {
        panic!("{:?}", destination.spec().disks);
    };
    assert_eq!(staying.id.as_deref(), Some("disk2"));
    assert_eq!(staying.rate_limit, Some(limit));
    wait_for(&second, &first_line("vdc"), "OTHER");
}

/// Returns the port of the bridge that forwards the frames for this MAC address.
fn port_of(mac: &str) -> Option<String> {
    let mut command = Command::new("bridge");
    let output = command.args(["fdb", "show", "br", "br0"]).output().unwrap();
    let entries = String::from_utf8(output.stdout).unwrap();
    let entry = entries.lines().find(|entry| entry.starts_with(mac))?;
    entry.split_whitespace().nth(2).map(str::to_owned)
}

#[test]
#[ignore = "needs a lab host"]
fn a_bridge_learns_the_new_port_of_a_silent_guest() {
    const MAC: &str = "02:00:00:00:00:07";
    enter();
    ip(&["link", "add", "br0", "type", "bridge"]);
    ip(&["link", "set", "br0", "up"]);
    for tap in ["tap0", "tap1"] {
        ip(&["tuntap", "add", tap, "mode", "tap", "vnet_hdr"]);
        ip(&["link", "set", tap, "master", "br0", "up"]);
    }
    let disk = empty_disk("announced");
    let directory = Directory::new("announced-vm");
    let at = |name: &str| directory.0.join(name);
    let mut spec = with_disk(disk.path(), &at("first"));
    spec.networks.push(NetworkSpec {
        tap: Some("tap0".to_owned()),
        mac: Some(MAC.parse().unwrap()),
        ..NetworkSpec::default()
    });
    let mut source = start(spec);
    // Without IPv6, the guest sends only what it is asked to.
    ask(
        &at("first"),
        "echo 1 >/proc/sys/net/ipv6/conf/all/disable_ipv6; \
         busybox ifconfig eth0 10.200.0.2 netmask 255.255.255.0 up; \
         busybox arping -c 1 -w 1 -I eth0 10.200.0.1",
    );
    assert_eq!(port_of(MAC).as_deref(), Some("tap0"));

    let mut overrides = moved(&at("second"));
    overrides["networks"] = json!({ "net0": { "tap": "tap1" } });
    let (sent, arrived) = migrate(&mut source, overrides);
    assert_eq!(sent, Ok(()));
    let _destination = arrived.unwrap();
    let started = Instant::now();
    while port_of(MAC).as_deref() != Some("tap1") {
        assert!(started.elapsed() < Duration::from_secs(60), "not learned");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_temporary_overlay_moves_with_the_guest() {
    let base = empty_disk("migrated-base");
    let directory = Directory::new("migrated-overlay");
    let at = |name: &str| directory.0.join(name);
    fs::create_dir(at("overlays")).unwrap();
    let mut source = start(temporary(base.path(), &at("overlays"), &at("first")));
    change(&at("first"), "earlier");
    let (sent, arrived) = migrate(&mut source, moved(&at("second")));
    assert_eq!(sent, Ok(()));
    let mut destination = arrived.unwrap();
    assert_eq!(content(&at("second")), "earlier");
    change(&at("second"), "goes_on");
    assert_eq!(fs::read_dir(at("overlays")).unwrap().count(), 0);

    // The same VM can move again.
    let (sent, arrived) = migrate(&mut destination, moved(&at("third")));
    assert_eq!(sent, Ok(()));
    let _third = arrived.unwrap();
    assert_eq!(content(&at("third")), "goes_on");
}

#[test]
#[ignore = "needs a lab host"]
fn a_paused_guest_arrives_paused() {
    let disk = empty_disk("migrated-paused");
    let directory = Directory::new("migrated-paused-vm");
    let at = |name: &str| directory.0.join(name);
    let mut source = start(serving(disk.path(), &at("overlay"), &at("first")));
    change(&at("first"), "earlier");
    source.act(Action::Pause).unwrap();
    let (sent, arrived) = migrate(&mut source, moved(&at("second")));
    assert_eq!(sent, Ok(()));
    let mut destination = arrived.unwrap();
    assert_eq!(destination.state(), VmState::Paused);
    destination.act(Action::Resume).unwrap();
    assert_eq!(content(&at("second")), "earlier");
}

#[test]
#[ignore = "needs a lab host"]
fn a_refused_guest_continues_at_the_source() {
    let disk = empty_disk("refused-migration");
    let directory = Directory::new("refused-migration-vm");
    let at = |name: &str| directory.0.join(name);
    let mut source = start(with_disk(disk.path(), &at("first")));
    change(&at("first"), "earlier");
    // The destination finds out before the transfer.
    let missing = json!({ "disks": { "disk1": { "path": at("missing") } } });
    let (sent, arrived) = migrate(&mut source, missing);
    assert_eq!(sent, Err(ErrorCode::MigrationRefused));
    let error = arrived.unwrap_err();
    assert_eq!(error.code(), ErrorCode::DiskNotOpened, "{error}");
    assert_eq!(source.state(), VmState::Running);
    change(&at("first"), "goes_on");

    // The destination finds out after the handover, because the socket of the source still exists.
    let (sent, arrived) = migrate(&mut source, json!({}));
    assert_eq!(sent, Err(ErrorCode::MigrationRefused));
    arrived.unwrap_err();
    assert_eq!(source.state(), VmState::Running);
    change(&at("first"), "onwards");

    let (sent, arrived) = migrate(&mut source, moved(&at("second")));
    assert_eq!(sent, Ok(()));
    let _destination = arrived.unwrap();
    assert_eq!(content(&at("second")), "onwards");
}

#[test]
#[ignore = "needs a lab host"]
fn a_lost_destination_does_not_stop_the_guest() {
    let disk = empty_disk("lost-migration");
    let directory = Directory::new("lost-migration-vm");
    let socket = directory.0.join("socket");
    let mut vm = start(with_disk(disk.path(), &socket));
    let (target, connection) = connection(LONG_PAUSE);
    drop(connection);
    vm.save(target).unwrap();
    let error = outcome(&mut vm).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MigrationInterrupted, "{error}");
    assert_eq!(vm.state(), VmState::Running);

    // A destination without an answer.
    let (target, _connection) = self::connection(LONG_PAUSE);
    vm.save(target).unwrap();
    assert!(vm.take_snapshot_outcome().is_none());
    vm.cancel_snapshot();
    assert_eq!(vm.state(), VmState::Running);
    change(&socket, "goes_on");

    // Another protocol.
    let (target, mut connection) = self::connection(LONG_PAUSE);
    connection
        .write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")
        .unwrap();
    vm.save(target).unwrap();
    outcome(&mut vm).unwrap_err();
    let _ = connection.read(&mut [0]);
    assert_eq!(vm.state(), VmState::Running);
}

#[test]
#[ignore = "needs a lab host"]
fn settings_cannot_change_after_the_final_state() {
    let disk = empty_disk("late-change");
    let directory = Directory::new("late-change-vm");
    let mut vm = start(with_disk(disk.path(), &directory.0.join("socket")));
    // The final state of a running guest follows only after the copy of its memory.
    let (target, _connection) = connection(LONG_PAUSE);
    vm.save(target).unwrap();
    vm.check_settings_can_change().unwrap();
    vm.cancel_snapshot();

    vm.act(Action::Pause).unwrap();
    let (target, _connection) = connection(LONG_PAUSE);
    vm.save(target).unwrap();
    let error = vm.check_settings_can_change().unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotInProgress, "{error}");
    vm.cancel_snapshot();
    vm.check_settings_can_change().unwrap();

    // The guest continues here after a snapshot, with each change.
    let snapshot = Directory::new("late-change-snapshot");
    vm.save(snapshot.files()).unwrap();
    vm.check_settings_can_change().unwrap();
    outcome(&mut vm).unwrap();
}

/// Returns the other end of a connection to `destination`. After `fast_bytes`, the connection waits
/// for `delay` before each piece of at most 128 KiB.
pub(crate) fn slow_connection(
    destination: UnixStream,
    fast_bytes: usize,
    delay: Duration,
) -> UnixStream {
    let (source, relay) = UnixStream::pair().unwrap();
    let (mut replies, mut answered) =
        (destination.try_clone().unwrap(), relay.try_clone().unwrap());
    thread::spawn(move || io::copy(&mut replies, &mut answered));
    thread::spawn(move || {
        let (mut relay, mut destination) = (relay, destination);
        let (mut piece, mut transferred) = (vec![0; 128 << 10], 0);
        while let Ok(length @ 1..) = relay.read(&mut piece) {
            transferred += length;
            if transferred > fast_bytes {
                thread::sleep(delay);
            }
            if destination.write_all(&piece[..length]).is_err() {
                break;
            }
        }
        // The other side learns of the end, although the thread for the replies still runs.
        let _ = relay.shutdown(Shutdown::Both);
        let _ = destination.shutdown(Shutdown::Both);
    });
    source
}

#[test]
#[ignore = "needs a lab host"]
fn a_busy_guest_moves_with_its_latest_memory() {
    let disk = empty_disk("written-migration");
    let directory = Directory::new("written-migration-vm");
    let at = |name: &str| directory.0.join(name);
    let mut spec = with_disk(disk.path(), &at("vm0"));
    spec.memory.size = ByteSize::from_mib(256);
    let mut vm = start(spec);
    // The guest overwrites a file with one of two contents in turn. A page that a migration has
    // missed still has the other content. This is visible only after a pause during the write, so
    // the write consists of small blocks, and the guest moves several times.
    let load = "for name in a b; do \
                busybox dd if=/dev/urandom of=/tmp/$name bs=1M count=8 2>/dev/null; done; \
                (while :; do for name in a b; do \
                busybox dd if=/tmp/$name of=/tmp/copy bs=512 conv=notrunc 2>/dev/null; \
                busybox cmp /tmp/$name /tmp/copy || echo wrong >>/tmp/wrong; \
                echo round >>/tmp/rounds; done; done) >/dev/null 2>&1 &";
    ask(&at("vm0"), load);
    let rounds = |name: &str| -> usize {
        let count = ask(&at(name), "busybox wc -l </tmp/rounds");
        // The file does not exist at first.
        let count = count.lines().next().unwrap_or_default();
        count.parse().unwrap_or(0)
    };
    for number in 0..10 {
        let (before, after) = (format!("vm{number}"), format!("vm{}", number + 1));
        while rounds(&before) < 2 {
            thread::sleep(Duration::from_millis(5));
        }
        let (sent, arrived) = migrate(&mut vm, moved(&at(&after)));
        assert_eq!(sent, Ok(()));
        vm = arrived.unwrap();
        // The guest completes its comparison after the arrival.
        let arrived = rounds(&after);
        while rounds(&after) < arrived + 2 {
            thread::sleep(Duration::from_millis(5));
        }
        let wrong = ask(&at(&after), "busybox cat /tmp/wrong 2>/dev/null");
        assert!(!wrong.contains("wrong"), "{wrong}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_migration_with_a_long_pause_fails() {
    let disk = empty_disk("busy-migration");
    let directory = Directory::new("busy-migration-vm");
    let at = |name: &str| directory.0.join(name);
    let mut spec = with_disk(disk.path(), &at("first"));
    spec.memory.size = ByteSize::from_mib(256);
    let mut vm = start(spec);
    // The guest writes the 20 MiB of the file to new memory again and again. The connection becomes
    // slower than any guest during the first pass, which transfers at least the file. With nested
    // virtualization and other load, a guest writes less than 16 MiB/s while its writes are logged.
    fill_memory(&at("first"));
    let load = "(while :; do busybox dd if=/tmp/file of=/dev/null bs=20M; done) >/dev/null 2>&1 &";
    ask(&at("first"), load);
    let (end, connection) = UnixStream::pair().unwrap();
    let source = OwnedFd::from(slow_connection(end, 16 << 20, Duration::from_millis(40))).into();
    let target = MigrationTarget::new(source, Duration::ZERO).unwrap();
    let overrides = moved(&at("second"));
    let destination = thread::spawn(|| receive(connection, overrides));
    vm.save(target).unwrap();
    let error = outcome(&mut vm).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MigrationPauseTooLong, "{error}");
    destination.join().unwrap().unwrap_err();
    assert_eq!(vm.state(), VmState::Running);
    change(&at("first"), "goes_on");
}

/// The destination gives up after 10 s without a message, and the pause would exceed its limit.
#[test]
#[ignore = "needs a lab host"]
fn a_slow_sync_of_a_shared_disk_precedes_the_pause() {
    let mut storage = NetworkBlockDevice::new();
    let served = storage.serve(1 << 20, 1 << 20);
    let directory = Directory::new("slow-sync-vm");
    let at = |name: &str| directory.0.join(name);
    // The source claims the device exclusively on this host, so the destination, which would be on
    // another host, finds a file with the same content under the same path.
    let (disk, device) = (at("disk"), NetworkBlockDevice::path());
    symlink(device, &disk).unwrap();
    let mut source = start(with_disk(&disk, &at("first")));
    change(&at("first"), "earlier");
    fs::remove_file(&disk).unwrap();
    let mut copy = File::create_new(&disk).unwrap();
    io::copy(&mut File::open(device).unwrap(), &mut copy).unwrap();
    served.lock().unwrap().next_flush_time = Duration::from_secs(12);

    let (target, connection) = connection(Duration::from_secs(5));
    let overrides = moved(&at("second"));
    let destination = thread::spawn(|| receive(connection, overrides));
    source.save(target).unwrap();
    outcome(&mut source).unwrap();
    let _destination = destination.join().unwrap().unwrap();
    assert_eq!(served.lock().unwrap().next_flush_time, Duration::ZERO);
    assert_eq!(content(&at("second")), "earlier");
}

/// Returns the other end of a connection to `destination` that ends without the last reply, as soon
/// as `end` receives a message.
fn connection_without_last_reply(destination: UnixStream, end: Receiver<()>) -> UnixStream {
    let (source, relay) = UnixStream::pair().unwrap();
    let (mut messages, mut received) =
        (relay.try_clone().unwrap(), destination.try_clone().unwrap());
    thread::spawn(move || io::copy(&mut messages, &mut received));
    thread::spawn(move || {
        let mut relay = relay;
        for reply in BufReader::new(destination).lines() {
            let reply = reply.unwrap();
            if reply.contains("taken-over") {
                break;
            }
            writeln!(relay, "{reply}").unwrap();
        }
        end.recv().unwrap();
        relay.shutdown(Shutdown::Both).unwrap();
    });
    source
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_cannot_be_paused_during_the_handover() {
    let disk = empty_disk("late-pause");
    let directory = Directory::new("late-pause-vm");
    let at = |name: &str| directory.0.join(name);
    let mut source = start(with_disk(disk.path(), &at("first")));
    let (end, connection) = UnixStream::pair().unwrap();
    let (cut, is_cut) = mpsc::channel();
    let relayed = OwnedFd::from(connection_without_last_reply(end, is_cut)).into();
    let target = MigrationTarget::new(relayed, LONG_PAUSE).unwrap();
    let overrides = moved(&at("second"));
    let destination = thread::spawn(|| receive(connection, overrides));
    source.save(target).unwrap();
    let deadline = Instant::now() + LONG_PAUSE;
    while !source.is_released() {
        assert!(Instant::now() < deadline, "the VM is not released");
        thread::sleep(Duration::from_millis(1));
        source.take_events();
    }
    let error = source.act(Action::Pause).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotInProgress, "{error}");
    let destination = destination.join().unwrap().unwrap();
    assert_eq!(destination.state(), VmState::Running);

    // The guest may have to continue here if the outcome is unknown.
    cut.send(()).unwrap();
    let error = outcome(&mut source).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MigrationOutcomeUnknown, "{error}");
    source.act(Action::Pause).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_source_without_a_reply_leaves_its_disks_alone() {
    let disk = empty_disk("unanswered-migration");
    let directory = Directory::new("unanswered-migration-vm");
    let at = |name: &str| directory.0.join(name);
    let sector = || fs::read(disk.path()).unwrap()[..3].to_vec();
    // The guest always has a write to the first sector in its queue, which the rate limit delays.
    let mut spec = with_disk(disk.path(), &at("first"));
    spec.disks[1].rate_limit = Some(serde_json::from_value(json!({ "operations": 4 })).unwrap());
    let mut source = start(spec);
    let write = "busybox dd bs=512 count=1 conv=sync oflag=direct of=/dev/vdb 2>/dev/null";
    let load = format!(
        "(while [ ! -e /tmp/end ]; do echo old | {write}; done; echo >/tmp/ended) >/dev/null 2>&1 &"
    );
    ask(&at("first"), &load);
    wait_until("the write of the guest", || sector() == b"old");

    let (end, connection) = UnixStream::pair().unwrap();
    let (cut, is_cut) = mpsc::channel();
    let relayed = OwnedFd::from(connection_without_last_reply(end, is_cut)).into();
    let target = MigrationTarget::new(relayed, LONG_PAUSE).unwrap();
    let overrides = moved(&at("second"));
    let destination = thread::scope(|scope| {
        let destination = scope.spawn(|| {
            let vm = receive(connection, overrides).unwrap();
            let end = "echo >/tmp/end; while [ ! -e /tmp/ended ]; do busybox sleep 0.1; done";
            ask(&at("second"), &format!("{end}; echo new | {write}"));
            assert_eq!(sector(), b"new");
            cut.send(()).unwrap();
            vm
        });
        source.save(target).unwrap();
        let error = outcome(&mut source).unwrap_err();
        assert_eq!(error.code(), ErrorCode::MigrationOutcomeUnknown, "{error}");
        destination.join().unwrap()
    });

    // The write in the queue of the source must not reach the disk of the destination.
    assert_eq!(source.state(), VmState::Paused);
    // The guest may have to continue here, for which a deadline can need an extension.
    source.check_settings_can_change().unwrap();
    let error = source.act(Action::Resume).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MigrationOutcomeUnknown, "{error}");
    thread::sleep(Duration::from_secs(1));
    assert_eq!(sector(), b"new");
    let (target, _connection) = self::connection(LONG_PAUSE);
    let error = source.save(target).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MigrationOutcomeUnknown, "{error}");
    assert_eq!(source.state(), VmState::Paused);

    // Without the destination, the guest continues on the source.
    drop(destination);
    source.act(Action::Resume).unwrap();
    wait_until("the write of the guest", || sector() == b"old");
}
