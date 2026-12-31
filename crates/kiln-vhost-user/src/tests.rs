//! Tests of the front end against a back end in another thread.

mod lost_back_ends;
mod memory_changes;
mod passed_back_ends;
mod protocol_violations;
mod queue_pairs;
mod state_transfers;
mod write_logs;

use std::path::PathBuf;
use std::process;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{env, fs};

use kiln_event_loop::{Step, Worker};
use kiln_virtio::{Device, DeviceKind, DeviceUnderTest, features};

use crate::back_end_socket::BackEndSocket;
use crate::message::{HAS_PROTOCOL_FEATURES, protocol};
use crate::test_back_end::{DEADLINE, Service, TestBackEnd};
use crate::{BackEndError, VhostUser, VhostUserSettings, default_queue_count};

/// The features that every back end of these tests has.
const FEATURES: u64 = HAS_PROTOCOL_FEATURES | features::VERSION_1 | features::EVENT_INDEX;

/// The size of the disks.
const DISK_SIZE: usize = 1 << 16;

/// The size of the disks in sectors.
const SECTOR_COUNT: u64 = 128;

/// The start of the guest memory for data.
const DATA: u64 = DeviceUnderTest::<VhostUser>::DATA;

/// Returns the path of a socket that no other test uses.
fn socket(name: &str) -> PathBuf {
    env::temp_dir().join(format!("kiln-vhost-user-{}-{name}", process::id()))
}

/// Returns the settings of a device.
fn settings(path: PathBuf, kind: DeviceKind) -> VhostUserSettings {
    VhostUserSettings {
        name: "test".to_owned(),
        socket: path,
        kind,
        queue_count: default_queue_count(kind),
        queue_size: 16,
        mac_address: [2, 0, 0, 0, 0, 1],
    }
}

/// Returns a disk of which every sector contains its number.
fn disk() -> Service {
    let content = (0..DISK_SIZE).map(|position| u8::try_from(position / 512).unwrap());
    Service::Disk(Arc::new(Mutex::new(content.collect())))
}

/// Starts a device for a driver that accepts all features.
fn start(path: PathBuf, kind: DeviceKind) -> DeviceUnderTest<VhostUser> {
    let device = VhostUser::connect(settings(path, kind)).unwrap();
    let accepted = device.features();
    DeviceUnderTest::start(device, accepted)
}

/// Requests a sector of a disk. The place `slot` in guest memory receives it.
fn read_sector(device: &mut DeviceUnderTest<VhostUser>, slot: u8, sector: u8) {
    let start = DATA + u64::from(slot) * 0x1000;
    let header = [&[0; 8], u64::from(sector).to_le_bytes().as_slice()].concat();
    device.write(start, &header);
    // An invalid status, which the device replaces.
    device.write(start + 0x800, &[0xff]);
    device.ask(
        0,
        &[(start, 16)],
        &[(start + 0x400, 512), (start + 0x800, 1)],
    );
}

/// Checks that a slot has received a sector.
fn assert_sector(device: &DeviceUnderTest<VhostUser>, slot: u8, sector: u8) {
    let start = DATA + u64::from(slot) * 0x1000;
    assert_eq!(device.read(start + 0x400, 512), [sector; 512]);
    assert_eq!(device.read(start + 0x800, 1), [0]);
}

/// Waits until a condition is met.
fn wait_until(is_met: impl Fn() -> bool) {
    let start = Instant::now();
    while !is_met() {
        assert!(start.elapsed() < Duration::from_secs(10), "timeout");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_back_end_serves_a_disk() {
    let path = socket("disk");
    let _back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let mut device = start(path, DeviceKind::Block);
    for sector in [3, 7] {
        read_sector(&mut device, 0, sector);
        assert_eq!(device.answers(0, 1)[0].1, 513);
        assert_sector(&device, 0, sector);
    }
}

#[test]
fn the_worker_is_idle_while_a_back_end_serves_the_queues() {
    let path = socket("idle");
    let _back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let back_ends = BackEndSocket::at(path.clone());
    let connection = back_ends.connect().unwrap();
    let settings = settings(path, DeviceKind::Block);
    let worker = Arc::new(Worker::stepped().unwrap());
    let device =
        VhostUser::with_connection(settings, back_ends, connection, || Ok(Arc::clone(&worker)));
    let mut device = DeviceUnderTest::start(device.unwrap(), FEATURES);
    let is_idle = |_| worker.step(Duration::ZERO) == Step::Idle;
    assert!((0..1000).any(is_idle), "the worker is never idle");
    read_sector(&mut device, 0, 1);
    device.answers(0, 1);
    assert_sector(&device, 0, 1);
}

#[test]
fn a_back_end_without_results_is_supported() {
    let path = socket("no-results");
    let missing = protocol::ALL & !protocol::CONFIGURATION;
    let _back_end = TestBackEnd::start_without(missing, &path, disk(), FEATURES);
    let mut device = start(path, DeviceKind::Block);
    read_sector(&mut device, 0, 5);
    device.answers(0, 1);
    assert_sector(&device, 0, 5);
}

#[test]
fn a_device_without_registers_needs_no_configuration_space() {
    let path = socket("entropy");
    let service = Service::Entropy(0x5a);
    let missing = protocol::CONFIGURATION;
    let _back_end = TestBackEnd::start_without(missing, &path, service, FEATURES);
    let mut device = start(path, DeviceKind::Entropy);
    device.ask(0, &[], &[(DATA, 64)]);
    device.answers(0, 1);
    assert_eq!(device.read(DATA, 64), [0x5a; 64]);
}

#[test]
fn a_disk_needs_a_configuration_space() {
    let path = socket("no-registers");
    let missing = protocol::CONFIGURATION;
    let _back_end = TestBackEnd::start_without(missing, &path, disk(), FEATURES);
    let error = VhostUser::connect(settings(path, DeviceKind::Block)).unwrap_err();
    assert!(matches!(error, BackEndError::Unsupported { .. }));
}

#[test]
fn a_missing_back_end_is_reported_immediately() {
    let start = Instant::now();
    let error = VhostUser::connect(settings(socket("nobody"), DeviceKind::Block)).unwrap_err();
    assert!(matches!(error, BackEndError::Connect(_)));
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_back_end_without_version_1_is_refused() {
    let path = socket("legacy");
    let _back_end = TestBackEnd::start(&path, disk(), HAS_PROTOCOL_FEATURES);
    let error = VhostUser::connect(settings(path, DeviceKind::Block)).unwrap_err();
    assert!(matches!(error, BackEndError::Unsupported { .. }));
}

#[test]
fn a_back_end_without_protocol_features_is_refused() {
    let path = socket("no-protocol-features");
    let _back_end = TestBackEnd::start(&path, disk(), FEATURES & !HAS_PROTOCOL_FEATURES);
    let error = VhostUser::connect(settings(path, DeviceKind::Block)).unwrap_err();
    assert!(matches!(error, BackEndError::Unsupported { .. }), "{error}");
}

#[test]
fn a_back_end_with_too_few_queues_is_refused() {
    let path = socket("few-queues");
    let _back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let mut settings = settings(path, DeviceKind::Block);
    settings.queue_count = 9;
    let error = VhostUser::connect(settings).unwrap_err();
    assert!(matches!(error, BackEndError::TooFewQueues { supported: 8 }));
}

#[test]
fn only_supported_features_are_offered() {
    /// `VIRTIO_BLK_F_RO`, which the guest must see.
    const READ_ONLY: u64 = 1 << 5;
    /// The legacy features `VIRTIO_BLK_F_BARRIER` and `VIRTIO_BLK_F_SCSI`, then
    /// `VIRTIO_BLK_F_CONFIG_WCE`, `VIRTIO_BLK_F_ZONED` and `VIRTIO_F_RING_PACKED`.
    const UNSUPPORTED: u64 = 1 << 0 | 1 << 7 | 1 << 11 | 1 << 17 | 1 << 34;
    let path = socket("features");
    let offered = FEATURES | READ_ONLY | UNSUPPORTED;
    let _back_end = TestBackEnd::start(&path, disk(), offered);
    let device = VhostUser::connect(settings(path, DeviceKind::Block)).unwrap();
    let expected = features::VERSION_1 | features::EVENT_INDEX | READ_ONLY;
    assert_eq!(device.features() | device.queue_features(), expected);
    assert_eq!(device.queue_features(), features::VERSION_1);
}

#[test]
fn a_back_end_uses_only_the_features_that_the_driver_accepted() {
    let path = socket("accepted-features");
    let back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let device = VhostUser::connect(settings(path, DeviceKind::Block)).unwrap();
    // The driver does not accept `VIRTIO_F_EVENT_IDX`.
    let _device = DeviceUnderTest::start(device, 0);
    back_end.wait_for_queues(1);
    let expected = HAS_PROTOCOL_FEATURES | features::VERSION_1;
    assert_eq!(back_end.accepted_features(), expected);
}

#[test]
fn a_network_card_offers_no_control_queue() {
    /// `VIRTIO_NET_F_CTRL_VQ`, its commands, and `VIRTIO_NET_F_MQ`.
    const CONTROL: u64 = 0b111_1111 << 17;
    /// `VIRTIO_NET_F_MRG_RXBUF`.
    const MERGEABLE_BUFFERS: u64 = 1 << 15;
    let path = socket("network-features");
    let offered = FEATURES | CONTROL | MERGEABLE_BUFFERS;
    let _back_end = TestBackEnd::start(&path, Service::Network, offered);
    let device = VhostUser::connect(settings(path, DeviceKind::Network)).unwrap();
    assert_eq!(
        device.features() & (CONTROL | MERGEABLE_BUFFERS),
        MERGEABLE_BUFFERS
    );
}

#[test]
fn registers_state_the_queues_of_the_guest() {
    let path = socket("registers");
    let _back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let mut settings = settings(path, DeviceKind::Block);
    settings.queue_count = 3;
    let device = VhostUser::connect(settings).unwrap();
    assert_eq!(device.queue_sizes(), [16; 3]);
    let mut registers = [0; 36];
    device.read_configuration(0, &mut registers);
    assert_eq!(registers[..8], SECTOR_COUNT.to_le_bytes());
    assert_eq!(registers[34..], [3, 0]);
}

#[test]
fn registers_of_other_devices_count_only_the_queues_for_requests() {
    let path = socket("registers-of-types");
    let _back_end = TestBackEnd::start(&path, Service::Network, FEATURES);
    let counts = [
        (DeviceKind::FileSystem, 40, Some(36..40)),
        (DeviceKind::Scsi, 36, Some(0..4)),
        (DeviceKind::Sound, 12, None),
    ];
    for (kind, size, count) in counts {
        let mut settings = settings(path.clone(), kind);
        // Two more than the default, which contains one for requests.
        settings.queue_count += 2;
        let device = VhostUser::connect(settings).unwrap();
        let mut expected = vec![0; size];
        if let Some(count) = count {
            expected[count].copy_from_slice(&3_u32.to_le_bytes());
        }
        let mut registers = vec![0xff; size];
        device.read_configuration(0, &mut registers);
        assert_eq!(registers, expected, "{kind}");
    }
}

#[test]
fn a_network_card_has_the_address_of_its_settings() {
    let path = socket("network-registers");
    let _back_end = TestBackEnd::start(&path, Service::Network, FEATURES);
    let device = VhostUser::connect(settings(path, DeviceKind::Network)).unwrap();
    let mut registers = [0xff; 8];
    device.read_configuration(0, &mut registers);
    assert_eq!(registers, [2, 0, 0, 0, 0, 1, 1, 0]);
}

#[test]
fn a_new_size_reaches_the_guest() {
    let path = socket("resize");
    let back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let mut device = start(path, DeviceKind::Block);
    read_sector(&mut device, 0, 1);
    device.answers(0, 1);
    let generation = device.configuration_generation();
    back_end.resize(2 * DISK_SIZE);
    wait_until(|| device.configuration_generation() != generation);
    let mut capacity = [0; 8];
    device.device.read_configuration(0, &mut capacity);
    assert_eq!(u64::from_le_bytes(capacity), 2 * SECTOR_COUNT);
}

#[test]
fn a_new_size_of_a_stopped_disk_reaches_the_guest() {
    let path = socket("resize-at-rest");
    let back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let device = start(path, DeviceKind::Block);
    let queues = device.stop();
    let generation = device.configuration_generation();
    // The front end receives this while it waits for the first reply after the stop.
    back_end.resize(2 * DISK_SIZE);
    device.resume(queues);
    wait_until(|| device.configuration_generation() != generation);
    let mut capacity = [0; 8];
    device.device.read_configuration(0, &mut capacity);
    assert_eq!(u64::from_le_bytes(capacity), 2 * SECTOR_COUNT);
}

#[test]
fn a_stop_completes_the_requests_in_flight() {
    let path = socket("stop");
    let back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let mut device = start(path, DeviceKind::Block);
    back_end.hold_requests(true);
    read_sector(&mut device, 0, 1);
    read_sector(&mut device, 1, 2);
    back_end.wait_for_held(2);
    let queues = device.stop();
    assert_eq!(device.answers(0, 2).len(), 2);
    assert_eq!(queues[0].queue.state().unwrap().position, 2);

    // The same back end continues after the stop.
    back_end.hold_requests(false);
    device.resume(queues);
    read_sector(&mut device, 2, 3);
    device.answers(0, 1);
    for (slot, sector) in [(0, 1), (1, 2), (2, 3)] {
        assert_sector(&device, slot, sector);
    }
    assert_eq!(back_end.completed_count(), 3);
    back_end.wait_for_connections(1);
}
