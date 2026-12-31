//! Tests of the migration of a paused VM while an overlay is not durable yet.

use std::fs;
use std::io::Read;
use std::ops::Range;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use kiln_block::{
    Block, Disk, DiskWriter, FreezeOutcome, IoMethod, NewOverlay, OverlayOutline, RingSupply,
    WhenFull, WhenNew,
};
use kiln_event_loop::Worker;
use kiln_image::ImageAccess;
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_migration::{ArrivingVm, MigrationSink};
use kiln_rate_limit::RateLimits;
use kiln_snapshot::{PageSet, SnapshotId};
use kiln_test_files::TestDirectory;
use kiln_units::{ByteSize, GuestAddress};

use super::*;
use crate::events::machine_events;
use crate::machine::MachineState;
use crate::migration::MigrationConnection;
use crate::snapshot::job::{MemoryView, OtherDisk};

/// The time that the destination waits for a message.
const PATIENCE: Duration = Duration::from_secs(2);

/// The time until the overlay is durable. It is longer than [`PATIENCE`].
const DELAY: Duration = Duration::from_secs(3);

/// Accepts the contents of a VM whose memory has only zeros.
struct Zeros;

impl<R: Read> MigrationSink<R> for Zeros {
    type Error = MigrationError;

    fn read_memory(&mut self, _: &[Range<u64>], _: &[u8], _: &mut R) -> Result<(), MigrationError> {
        panic!("no page has content")
    }

    fn clear_memory(&mut self, _: Range<u64>) -> Result<(), MigrationError> {
        Ok(())
    }

    fn write_sectors(&mut self, _: u32, _: Range<u64>, _: &[u8]) -> Result<(), MigrationError> {
        panic!("no overlay is copied")
    }

    fn clear_sectors(&mut self, _: u32, _: Range<u64>) -> Result<(), MigrationError> {
        panic!("no overlay is copied")
    }

    fn sync_sectors(&mut self) -> Result<(), MigrationError> {
        Ok(())
    }

    fn begin_disk(&mut self, _: &str, _: u64) -> Result<(), MigrationError> {
        panic!("no disk is copied")
    }

    fn write_disk(&mut self, _: u64, _: &[u8]) -> Result<(), MigrationError> {
        panic!("no disk is copied")
    }
}

/// Returns a state, which the source only serializes.
#[cfg(target_arch = "x86_64")]
fn state() -> MachineState {
    let file = include_bytes!("../../../../tests/snapshots/1.0/full/state");
    kiln_snapshot::read_state(&file[..]).unwrap().1
}

/// Returns a state, which the source only serializes.
#[cfg(target_arch = "aarch64")]
fn state() -> MachineState {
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

/// Returns a disk whose overlay was frozen for a fork, and is durable after [`DELAY`].
fn forked_disk(directory: &TestDirectory) -> (Block, JoinHandle<()>) {
    let [base, overlay, new] = ["base", "overlay", "new"].map(|name| directory.join(name));
    fs::write(&base, vec![0xff; 1 << 20]).unwrap();
    let open = || Disk::open(&base, ImageAccess::ReadOnly, "disk0").unwrap();
    // The freeze of an overlay without content has no effect.
    let outline = OverlayOutline {
        sector_count: 2048,
        base_sector_count: 2048,
        below: 0,
    };
    let mut written = open().receive_overlay(&overlay, &[], &outline).unwrap();
    written.write(0..8, &[1; 4096]).unwrap();
    written.complete().unwrap();
    written.keep();
    let block = Block::new(
        vec![Arc::new(Worker::start("test").unwrap())],
        open().with_overlay(&overlay, &[], WhenNew::Refuse).unwrap(),
        IoMethod::Synchronous,
        Arc::new(RingSupply::until_confinement()),
        RateLimits::default(),
    )
    .unwrap();
    let frozen = block.freeze_overlay(NewOverlay::create(&new).unwrap());
    let FreezeOutcome::Frozen {
        settler: Some(settler),
    } = frozen.unwrap()
    else {
        panic!("the overlay has content");
    };
    let settling = thread::spawn(move || {
        thread::sleep(DELAY);
        settler.run(WhenFull::Fail).unwrap();
    });
    (block, settling)
}

/// Returns the contents of a paused VM with 2 MiB of zeros.
fn contents(other_disks: Vec<OtherDisk>, layers: Vec<OtherDisk>) -> SavedContents {
    let ram = RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_mib(2),
    };
    SavedContents {
        state: state(),
        memory: GuestMemory::new(&[ram], Backing::Private).unwrap(),
        view: MemoryView::Shared,
        changes: PageSet::new(512),
        live_copy: None,
        overlays: Vec::new(),
        disks: Vec::new(),
        other_disks,
        layers,
    }
}

/// Checks that the destination receives a paused VM with these contents.
fn check_arrival(contents: SavedContents) {
    let (source, destination) = UnixStream::pair().unwrap();
    let arrival = thread::spawn(move || {
        let is_wanted = Arc::new(AtomicBool::new(true));
        let connection = MigrationConnection::new(OwnedFd::from(destination).into(), is_wanted);
        let connection = connection.unwrap().with_patience(PATIENCE);
        let (mut vm, _) = ArrivingVm::receive(connection.clone(), connection)?;
        vm.accept()?;
        vm.read_contents(&mut Zeros)?;
        // This fails, because the source never releases the VM.
        let _ = vm.confirm();
        Ok::<_, MigrationError>(())
    });
    let target = MigrationTarget::new(OwnedFd::from(source).into(), Duration::from_secs(1));
    let target = target.unwrap();
    let is_wanted = Arc::clone(target.is_wanted());
    let id = SnapshotId::from_random([1; 16]);
    let job = SnapshotJob::new(id, Arc::new(target.into()), contents, is_wanted);
    let (events, _receiver) = machine_events().unwrap();
    let sent = job.write(&events, &mut JointSync::default()).map(drop);
    // The error of the destination is the reason for an error of the source.
    arrival.join().unwrap().unwrap();
    sent.unwrap();
}

/// Returns the entry of the only disk in a list of the contents.
fn only(writer: DiskWriter) -> Vec<OtherDisk> {
    let name = "disk `disk0`".to_owned();
    vec![OtherDisk { name, writer }]
}

#[test]
fn the_destination_waits_for_a_disk_that_is_not_copied() {
    let directory = TestDirectory::new("migration-other-disk");
    let (block, settling) = forked_disk(&directory);
    check_arrival(contents(only(block.disk_writer()), Vec::new()));
    settling.join().unwrap();
}

#[test]
fn the_destination_waits_for_the_layers_of_a_copied_overlay() {
    let directory = TestDirectory::new("migration-layers");
    let (block, settling) = forked_disk(&directory);
    check_arrival(contents(Vec::new(), only(block.layer_writer())));
    settling.join().unwrap();
}
