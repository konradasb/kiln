//! Tests of the identities of the disks in a snapshot, with disks without a guest.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use kiln_block::{Block, Disk, IoMethod, OverlayOutline, RingSupply, SnapshotBasis};
use kiln_event_loop::Worker;
use kiln_image::ImageAccess;
use kiln_memory::{Backing, RamRange};
use kiln_rate_limit::RateLimits;
use kiln_snapshot::{STATE_FILE, read_state, receive_snapshot};
use kiln_spec::DiskSpec;
use kiln_test_files::TestDirectory;
use kiln_units::{ByteSize, GuestAddress};
use serde_json::json;

use super::*;
use crate::RestoredDisks;
use crate::events::machine_events;
use crate::machine::open_restored_disk;
use crate::snapshot::StreamTarget;

/// The ID of the disk.
const DISK: &str = "disk0";

/// Returns a state, which the job only serializes.
#[cfg(target_arch = "x86_64")]
pub(super) fn state() -> MachineState {
    let file = include_bytes!("../../../tests/snapshots/1.0/full/state");
    kiln_snapshot::read_state(&file[..]).unwrap().1
}

/// Returns a state, which the job only serializes.
#[cfg(target_arch = "aarch64")]
pub(super) fn state() -> MachineState {
    let state = serde_json::json!({
        "spec": { "boot": { "kernel": "/unused" } },
        "vcpus": [],
        "clocks": { "wall_ns": 0, "counter_hz": 1, "vcpus": [] },
        "board": {
            "serial": kiln_devices::SerialState::default(),
            "power_button": kiln_devices::PowerButtonState::default(),
            "interrupt_controller": null,
            "virtio": [],
        },
    });
    serde_json::from_value(state).unwrap()
}

/// Creates a persistent overlay like the destination of a migration, which copies its sectors.
fn copied_overlay(base: &Path, overlay: &Path, value: u8) {
    let base = Disk::open(base, ImageAccess::ReadOnly, DISK).unwrap();
    let outline = OverlayOutline {
        sector_count: 2048,
        base_sector_count: 2048,
        below: 0,
    };
    let mut copied = base.receive_overlay(overlay, &[], &outline).unwrap();
    copied.write(0..8, &[value; 4096]).unwrap();
    copied.complete().unwrap();
    copied.keep();
}

/// Saves a VM with this disk to a stream, and returns the directory with the received files.
fn save_to_stream(directory: &TestDirectory, name: &str, disk: Disk) -> PathBuf {
    let block = Block::new(
        vec![Arc::new(Worker::start("test").unwrap())],
        disk,
        IoMethod::Synchronous,
        Arc::new(RingSupply::until_confinement()),
        RateLimits::default(),
    );
    let ram = RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_mib(2),
    };
    let contents = SavedContents {
        state: state(),
        memory: GuestMemory::new(&[ram], Backing::Private).unwrap(),
        view: MemoryView::Shared,
        changes: PageSet::new(512),
        live_copy: None,
        overlays: Vec::new(),
        disks: vec![CopiedDisk {
            id: DISK.to_owned(),
            copy: block
                .unwrap()
                .disk_copy(SnapshotBasis::ListedLayers)
                .unwrap(),
        }],
        other_disks: Vec::new(),
        layers: Vec::new(),
    };
    let path = directory.join(format!("{name}.stream"));
    let target = SnapshotTarget::from(StreamTarget {
        output: fs::File::create_new(&path).unwrap(),
        parent: None,
        disks: BTreeSet::from([DISK.to_owned()]),
        preamble: Vec::new(),
    });
    let is_wanted = target.new_flag();
    let id = SnapshotId::from_random([1; 16]);
    let job = SnapshotJob::new(id, Arc::new(target), contents, is_wanted);
    let (events, _receiver) = machine_events().unwrap();
    job.write(&events, &mut JointSync::default()).unwrap();
    let received = directory.join(name);
    receive_snapshot(fs::File::open(path).unwrap(), &received).unwrap();
    received
}

/// Saves two VMs, whose disks have the same base and other contents. Returns the directories.
fn save_two(directory: &TestDirectory, base: &Path) -> [PathBuf; 2] {
    fs::write(base, vec![0xff; 1 << 20]).unwrap();
    [1, 2].map(|value| {
        let overlay = directory.join(format!("overlay-{value}"));
        copied_overlay(base, &overlay, value);
        // The state of a migration has no identity of a persistent overlay, which has its own file.
        let spec = json!({ "id": DISK, "path": base, "overlay": overlay });
        let spec: DiskSpec = serde_json::from_value(spec).unwrap();
        let disk = open_restored_disk(&spec, RestoredDisks::default(), Vec::new()).unwrap();
        save_to_stream(directory, &format!("saved-{value}"), disk)
    })
}

#[test]
fn a_disk_in_a_stream_has_the_identity_of_its_file() {
    let directory = TestDirectory::new("stream-identity");
    let base = directory.join("base");
    let saved = save_two(&directory, &base);
    let spec = json!({ "id": DISK, "path": base, "temporary_overlay": &*directory });
    let spec: DiskSpec = serde_json::from_value(spec).unwrap();
    let open = |state: &Path, disk: &Path| {
        let file = fs::File::open(state.join(STATE_FILE)).unwrap();
        let (_, state) = read_state::<MachineState>(file).unwrap();
        assert_eq!(state.disk_identities.len(), 1);
        let files = vec![disk.join(SavedDisk::file_name(DISK))];
        let disks = [(DISK.to_owned(), files)].into_iter().collect();
        open_restored_disk(&spec, disks, state.disk_identities)
    };
    let [one, other] = &saved;
    open(one, one).unwrap();
    open(other, other).unwrap();
    let error = open(one, other).unwrap_err().to_string();
    let file = other.join(SavedDisk::file_name(DISK));
    assert!(error.contains(file.to_str().unwrap()), "{error}");
}

#[test]
fn a_restore_with_another_disk_leaves_no_overlay() {
    let directory = TestDirectory::new("refused-overlay");
    let base = directory.join("base");
    let saved = save_two(&directory, &base);
    let file = fs::File::open(saved[0].join(STATE_FILE)).unwrap();
    let (_, state) = read_state::<MachineState>(file).unwrap();
    let overlay = directory.join("new-overlay");
    // A restore adds the files of a disk with a persistent overlay to the layers of its spec.
    let restore = |snapshot: &Path| {
        let layer = snapshot.join(SavedDisk::file_name(DISK));
        let spec = json!({ "id": DISK, "path": base, "overlay": overlay, "layers": [layer] });
        let spec: DiskSpec = serde_json::from_value(spec).unwrap();
        let disks = [(DISK.to_owned(), Vec::new())].into_iter().collect();
        open_restored_disk(&spec, disks, state.disk_identities.clone())
    };
    restore(&saved[1]).unwrap_err();
    assert!(!overlay.exists());
    restore(&saved[0]).unwrap();
}
