//! Live migrations that copy the persistent overlay of a disk.

use std::collections::BTreeSet;
use std::fs::File;
use std::hash::{DefaultHasher, Hasher};
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use kiln_error_codes::ErrorCode;
use kiln_spec::VmSpec;
use kiln_vmm::{Action, MigrationTarget, RestoreError, StopReason, Vm, VmState};
use serde_json::{Value, json};

use crate::hotplug::EJECT;
use crate::migration::{LONG_PAUSE, connection, moved, receive, slow_connection};
use crate::overlays::{serving, start};
use crate::saved_disks::{DISK, change, content, restore, save};
use crate::shares::wait_until;
use crate::snapshots::{Directory, outcome};
use crate::vsock::ask;

/// The size of the disk in bytes.
const DISK_BYTES: usize = 48 << 20;

/// Writes 20 MiB of random data to the disk after its first 8 MiB, and zeros to the last MiB.
const FILL: &str = "busybox dd if=/dev/urandom of=/dev/vdb bs=1M seek=8 count=20 2>/dev/null; \
                    busybox dd if=/dev/zero of=/dev/vdb bs=1M seek=47 count=1 2>/dev/null; \
                    busybox sync";

/// Prints the checksum of this data, and of the parts of the base around it.
const SUM_OF_DISK: &str = "echo 3 >/proc/sys/vm/drop_caches; \
                           busybox dd if=/dev/vdb bs=1M skip=8 2>/dev/null | busybox md5sum";

/// Repeatedly writes a block of random data to one of 64 places in the first 8 MiB of the disk, and
/// stores its checksum in the guest memory.
const LOAD: &str = "(n=0; while [ ! -e /tmp/end ]; do place=$((n % 64)); \
                    busybox dd if=/dev/urandom of=/tmp/block bs=128k count=1 2>/dev/null; \
                    busybox dd if=/tmp/block of=/dev/vdb bs=128k seek=$place oflag=direct \
                    2>/dev/null; \
                    busybox md5sum </tmp/block >/tmp/sum.$place; echo round >>/tmp/rounds; \
                    n=$((n + 1)); done; echo >/tmp/ended) >/dev/null 2>&1 &";

/// Ends the load, and compares the disk with all checksums. Prints the number of compared blocks.
const CHECK: &str = "echo >/tmp/end; while [ ! -e /tmp/ended ]; do busybox sleep 0.1; done; \
                     echo 3 >/proc/sys/vm/drop_caches; place=0; count=0; \
                     while [ $place -lt 64 ]; do if [ -e /tmp/sum.$place ]; then \
                     sum=$(busybox dd if=/dev/vdb bs=128k skip=$place count=1 2>/dev/null \
                     | busybox md5sum); [ \"$sum\" = \"$(busybox cat /tmp/sum.$place)\" ] \
                     || echo wrong $place; count=$((count + 1)); fi; place=$((place + 1)); done; \
                     busybox rm /tmp/end /tmp/ended; echo checked $count";

/// The files of a test.
pub(crate) struct Files(Directory);

impl Files {
    /// Creates a directory with a base for the disk. Every byte of the base is 0xff, so that
    /// missing sectors are noticed.
    pub(crate) fn new(test: &str) -> Self {
        let directory = Directory::new(&format!("copied-overlay-{test}"));
        std::fs::write(directory.0.join("base"), vec![0xff; DISK_BYTES]).unwrap();
        Self(directory)
    }

    pub(crate) fn at(&self, name: &str) -> PathBuf {
        self.0.0.join(name)
    }

    /// Returns the path of the overlay of this VM.
    pub(crate) fn overlay(&self, vm: &str) -> PathBuf {
        self.at(&format!("{vm}.overlay"))
    }

    /// Returns the spec of this VM.
    pub(crate) fn spec(&self, vm: &str) -> VmSpec {
        serving(&self.at("base"), &self.overlay(vm), &self.at(vm))
    }

    /// Returns the overrides for the migration to this VM, whose overlay is a new file.
    pub(crate) fn moved(&self, vm: &str) -> Value {
        let mut overrides = moved(&self.at(vm));
        overrides["disks"] = json!({ DISK: { "overlay": self.overlay(vm) } });
        overrides
    }
}

/// Returns the target with a copy of the overlay.
pub(crate) fn copying(target: MigrationTarget) -> MigrationTarget {
    target.copying_overlays(BTreeSet::from([DISK.to_owned()]))
}

/// Migrates a VM with a copy of the overlay. Returns the results of both sides.
fn migrate(vm: &mut Vm, overrides: Value) -> (Result<(), ErrorCode>, Result<Vm, RestoreError>) {
    let (target, connection) = connection(LONG_PAUSE);
    thread::scope(|scope| {
        let destination = scope.spawn(|| receive(connection, overrides));
        vm.save(copying(target)).unwrap();
        let sent = outcome(vm).map(|_| ()).map_err(|error| error.code());
        (sent, destination.join().unwrap())
    })
}

/// Returns a number that identifies the content of a file.
fn fingerprint(path: &Path) -> u64 {
    let mut file = File::open(path).unwrap();
    let (mut hasher, mut piece) = (DefaultHasher::new(), vec![0; 1 << 20]);
    loop {
        let length = file.read(&mut piece).unwrap();
        if length == 0 {
            return hasher.finish();
        }
        hasher.write(&piece[..length]);
    }
}

/// Waits until the load has written this number of blocks since now.
fn wait_for_rounds(socket: &Path, count: usize) {
    let rounds = || -> usize {
        let count = ask(socket, "busybox wc -l </tmp/rounds");
        // The file does not exist at first.
        let count = count.lines().next().unwrap_or_default();
        count.parse().unwrap_or(0)
    };
    let end = rounds() + count;
    wait_until("the writes of the guest", || rounds() >= end);
}

/// Checks all blocks that the load has written.
#[track_caller]
fn check_blocks(socket: &Path) {
    let answer = ask(socket, CHECK);
    assert!(!answer.contains("wrong"), "{answer}");
    let count = answer
        .lines()
        .find_map(|line| line.strip_prefix("checked "));
    // The load has written at least the first blocks before and after each migration.
    assert!(
        count.is_some_and(|count| count.parse::<u32>().unwrap() >= 40),
        "{answer}"
    );
}

#[test]
#[ignore = "needs a lab host"]
fn an_overlay_moves_while_the_guest_writes_to_it() {
    let files = Files::new("busy");
    let base = fingerprint(&files.at("base"));
    let mut vm = start(files.spec("vm0"));
    ask(&files.at("vm0"), FILL);
    let sum = ask(&files.at("vm0"), SUM_OF_DISK);
    ask(&files.at("vm0"), LOAD);
    for number in 0..4 {
        let [before, after] = [number, number + 1].map(|number| format!("vm{number}"));
        // Each block has content from the current VM.
        wait_for_rounds(&files.at(&before), 64);
        let (sent, arrived) = migrate(&mut vm, files.moved(&after));
        assert_eq!(sent, Ok(()));
        assert_eq!(vm.stop_cause().unwrap().reason, StopReason::Migrated);
        vm = arrived.unwrap();
        // The load soon replaces all blocks, and with them those that the migration has missed.
        check_blocks(&files.at(&after));
        assert_eq!(ask(&files.at(&after), SUM_OF_DISK), sum);

        // The VM on the source has ended, but the user decides about its file.
        let earlier = fingerprint(&files.overlay(&before));
        ask(&files.at(&after), LOAD);
        wait_for_rounds(&files.at(&after), 20);
        assert_eq!(fingerprint(&files.overlay(&before)), earlier);
    }
    check_blocks(&files.at("vm4"));
    change(&files.at("vm4"), "written");
    vm.kill();
    drop(vm);
    // The last overlay is complete without the VMs before.
    let _vm = start(files.spec("vm4"));
    assert_eq!(content(&files.at("vm4")), "written");
    assert_eq!(ask(&files.at("vm4"), SUM_OF_DISK), sum);
    assert_eq!(fingerprint(&files.at("base")), base);
}

#[test]
#[ignore = "needs a lab host"]
fn a_paused_guest_moves_with_its_overlay() {
    let files = Files::new("paused");
    let mut source = start(files.spec("first"));
    change(&files.at("first"), "earlier");
    source.act(Action::Pause).unwrap();
    let (sent, arrived) = migrate(&mut source, files.moved("second"));
    assert_eq!(sent, Ok(()));
    let mut destination = arrived.unwrap();
    assert_eq!(destination.state(), VmState::Paused);
    destination.act(Action::Resume).unwrap();
    assert_eq!(content(&files.at("second")), "earlier");
}

/// The destination knows the disks from the start of the migration.
#[test]
#[ignore = "needs a lab host"]
fn a_guest_moves_with_a_disk_that_it_releases_in_the_meantime() {
    let files = Files::new("released");
    let mut spec = files.spec("first");
    spec.lifecycle.hotplug = true;
    let mut source = start(spec);
    let (target, connection) = connection(LONG_PAUSE);
    let mut destination = thread::scope(|scope| {
        let destination = scope.spawn(|| receive(connection, files.moved("second")));
        source.save(copying(target)).unwrap();
        // This thread processes the event of the guest only during the next call.
        assert_eq!(ask(&files.at("first"), EJECT), "\nexit 0\n");
        outcome(&mut source).unwrap();
        destination.join().unwrap().unwrap()
    });
    assert_eq!(source.stop_cause().unwrap().reason, StopReason::Migrated);
    assert_eq!(destination.spec().disks.len(), 2);
    destination.take_events();
    assert_eq!(destination.spec().disks.len(), 1);
    assert_eq!(destination.state(), VmState::Running);
}

#[test]
#[ignore = "needs a lab host"]
fn a_moved_overlay_can_be_saved_in_a_snapshot() {
    let files = Files::new("saved");
    let mut spec = files.spec("first");
    spec.memory.track_changes = true;
    let mut source = start(spec);
    change(&files.at("first"), "earlier");
    let (sent, arrived) = migrate(&mut source, files.moved("second"));
    assert_eq!(sent, Ok(()));
    let mut vm = arrived.unwrap();
    let (full, id, _) = save(&mut vm, "copied-overlay-full", None);
    change(&files.at("second"), "changed");
    let (incremental, _, _) = save(&mut vm, "copied-overlay-incremental", Some(id));
    drop(vm);
    let _restored = restore(&incremental, &[&full], files.moved("third")).unwrap();
    assert_eq!(content(&files.at("third")), "changed");
}

#[test]
#[ignore = "needs a lab host"]
fn a_failed_migration_leaves_the_overlay_on_the_source() {
    let files = Files::new("failed");
    let mut source = start(files.spec("first"));
    ask(&files.at("first"), FILL);
    let sum = ask(&files.at("first"), SUM_OF_DISK);
    let overlay = fingerprint(&files.overlay("first"));

    // The destination does not replace the overlay of the source.
    let (sent, arrived) = migrate(&mut source, moved(&files.at("second")));
    assert_eq!(sent, Err(ErrorCode::MigrationRefused));
    let error = arrived.unwrap_err();
    assert_eq!(error.code(), ErrorCode::OverlayNotUsable, "{error}");

    // The destination fails after the copy, because the socket of the source still exists.
    let mut overrides = files.moved("second");
    overrides["vsock"]["socket"] = json!(files.at("first"));
    let (sent, arrived) = migrate(&mut source, overrides);
    assert_eq!(sent, Err(ErrorCode::MigrationRefused));
    arrived.unwrap_err();
    assert!(!files.overlay("second").exists());

    assert_eq!(source.state(), VmState::Running);
    assert_eq!(fingerprint(&files.overlay("first")), overlay);
    assert_eq!(ask(&files.at("first"), SUM_OF_DISK), sum);
    change(&files.at("first"), "goes_on");

    let (sent, arrived) = migrate(&mut source, files.moved("second"));
    assert_eq!(sent, Ok(()));
    let _destination = arrived.unwrap();
    assert_eq!(content(&files.at("second")), "goes_on");
    assert_eq!(ask(&files.at("second"), SUM_OF_DISK), sum);
}

#[test]
#[ignore = "needs a lab host"]
fn a_cancelled_migration_leaves_the_overlay_on_the_source() {
    let files = Files::new("cancelled");
    let mut source = start(files.spec("first"));
    ask(&files.at("first"), FILL);
    let sum = ask(&files.at("first"), SUM_OF_DISK);
    let overlay = fingerprint(&files.overlay("first"));

    let (end, connection) = UnixStream::pair().unwrap();
    // The transfer needs several seconds after the first 4 MiB.
    let relayed = slow_connection(end, 4 << 20, Duration::from_millis(50));
    let target = MigrationTarget::new(OwnedFd::from(relayed).into(), LONG_PAUSE).unwrap();
    let overrides = files.moved("second");
    let destination = thread::spawn(|| receive(connection, overrides));
    source.save(copying(target)).unwrap();
    wait_until("the copy of the overlay", || {
        files.overlay("second").exists()
    });
    thread::sleep(Duration::from_millis(200));
    assert!(source.take_snapshot_outcome().is_none());
    source.cancel_snapshot();
    destination.join().unwrap().unwrap_err();
    assert!(!files.overlay("second").exists());

    assert_eq!(source.state(), VmState::Running);
    assert_eq!(fingerprint(&files.overlay("first")), overlay);
    assert_eq!(ask(&files.at("first"), SUM_OF_DISK), sum);
    change(&files.at("first"), "goes_on");
    assert_eq!(content(&files.at("first")), "goes_on");
}

#[test]
#[ignore = "needs a lab host"]
fn only_a_persistent_overlay_can_be_copied() {
    let files = Files::new("refused");
    let mut vm = start(files.spec("first"));
    for disk in ["disk0", "disk7"] {
        let (target, _connection) = connection(LONG_PAUSE);
        let target = target.copying_overlays(BTreeSet::from([disk.to_owned()]));
        let error = vm.save(target).unwrap_err();
        assert_eq!(error.code(), ErrorCode::DiskNotSaveable, "{error}");
    }
    assert_eq!(vm.state(), VmState::Running);
}
