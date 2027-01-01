//! Tests of back ends that end and start again while the guest uses the device.

use std::os::unix::net::{UnixListener, UnixStream};

use super::*;
use crate::connection::Connection;
use crate::device::shared::MAX_LOST;

/// The time in which a device that must not stop is observed.
const PATIENCE: Duration = Duration::from_millis(300);

#[test]
fn a_new_back_end_continues_an_idle_disk() {
    let path = socket("idle-loss");
    let missing = protocol::REQUEST_RECORD;
    let service = disk();
    let back_end = TestBackEnd::start_without(missing, &path, service.clone(), FEATURES);
    let mut device = start(path.clone(), DeviceKind::Block);
    read_sector(&mut device, 0, 1);
    device.answers(0, 1);
    drop(back_end);
    let back_end = TestBackEnd::start_without(missing, &path, service, FEATURES);
    // Before that, the device could not tell a new request from one in flight.
    back_end.wait_for_queues(1);
    read_sector(&mut device, 1, 2);
    device.answers(0, 1);
    assert_sector(&device, 1, 2);
}

/// The driver of a network card can enable only its control queue.
#[test]
fn a_device_without_data_queues_connects_again_and_stops() {
    let path = socket("no-queues");
    let back_end = TestBackEnd::start(&path, Service::Network, FEATURES);
    let device = start(path.clone(), DeviceKind::Network);
    let _ = device.stop();
    device.resume(Vec::new());
    drop(back_end);
    // The device notices the loss at the next request, and cannot connect yet.
    let _ = device.device.update_memory();
    std::thread::sleep(PATIENCE);
    let back_end = TestBackEnd::start(&path, Service::Network, FEATURES);
    back_end.wait_for_connections(1);
    drop(back_end);
    let _ = device.device.update_memory();
    std::thread::sleep(PATIENCE);
    assert_eq!(device.stop().len(), 0);
}

#[test]
fn a_new_back_end_repeats_only_the_requests_in_flight() {
    let path = socket("record");
    let service = disk();
    let back_end = TestBackEnd::start(&path, service.clone(), FEATURES);
    let mut device = start(path.clone(), DeviceKind::Block);
    // The positions of the queue differ from those of the record.
    for _ in 0..20 {
        read_sector(&mut device, 0, 9);
        device.answers(0, 1);
    }
    back_end.hold_requests(true);
    for slot in 0..3 {
        read_sector(&mut device, slot, slot + 1);
    }
    back_end.wait_for_held(3);
    back_end.return_newest();
    device.answers(0, 1);
    assert_sector(&device, 2, 3);
    drop(back_end);

    let back_end = TestBackEnd::start(&path, service, FEATURES);
    device.answers(0, 2);
    assert_sector(&device, 0, 1);
    assert_sector(&device, 1, 2);
    read_sector(&mut device, 3, 4);
    device.answers(0, 1);
    assert_sector(&device, 3, 4);
    assert_eq!(back_end.completed_count(), 3);
}

#[test]
fn unknown_requests_in_flight_break_a_disk() {
    let path = socket("no-record");
    let missing = protocol::REQUEST_RECORD;
    let service = disk();
    let back_end = TestBackEnd::start_without(missing, &path, service.clone(), FEATURES);
    let mut device = start(path.clone(), DeviceKind::Block);
    back_end.hold_requests(true);
    read_sector(&mut device, 0, 1);
    back_end.wait_for_held(1);
    drop(back_end);
    let back_end = TestBackEnd::start_without(missing, &path, service, FEATURES);
    device.wait_until_broken();
    assert_eq!(back_end.completed_count(), 0);
    // A driver can reset the device.
    assert_eq!(device.stop().len(), 1);
}

#[test]
fn a_network_continues_without_a_record() {
    let path = socket("network-loss");
    let missing = protocol::REQUEST_RECORD;
    let back_end = TestBackEnd::start_without(missing, &path, Service::Network, FEATURES);
    let mut device = start(path.clone(), DeviceKind::Network);
    // A receive buffer is always outstanding.
    device.ask(0, &[], &[(DATA, 2048)]);
    back_end.hold_requests(true);
    device.ask(1, &[(DATA, 64)], &[]);
    back_end.wait_for_held(1);
    drop(back_end);
    let _back_end = TestBackEnd::start_without(missing, &path, Service::Network, FEATURES);
    device.answers(1, 1);
    assert!(!device.signal.is_broken());
}

#[test]
fn a_new_back_end_must_have_the_features_of_the_guest() {
    let path = socket("fewer-features");
    let service = disk();
    let back_end = TestBackEnd::start(&path, service.clone(), FEATURES);
    let mut device = start(path.clone(), DeviceKind::Block);
    drop(back_end);
    let without_index = FEATURES & !features::EVENT_INDEX;
    let back_end = TestBackEnd::start(&path, service.clone(), without_index);
    // The front end does not use this back end, and tries again.
    back_end.wait_for_connections(3);
    read_sector(&mut device, 0, 1);
    assert_eq!(back_end.completed_count(), 0);
    drop(back_end);
    let _back_end = TestBackEnd::start(&path, service, FEATURES);
    device.answers(0, 1);
    assert_sector(&device, 0, 1);
}

#[test]
fn a_new_back_end_may_have_other_registers() {
    let path = socket("other-registers");
    let back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let device = start(path.clone(), DeviceKind::Block);
    let generation = device.configuration_generation();
    drop(back_end);
    let larger = Service::Disk(Arc::new(Mutex::new(vec![0; 4 * DISK_SIZE])));
    let _back_end = TestBackEnd::start(&path, larger, FEATURES);
    wait_until(|| device.configuration_generation() != generation);
    let mut capacity = [0; 8];
    device.device.read_configuration(0, &mut capacity);
    assert_eq!(u64::from_le_bytes(capacity), 4 * SECTOR_COUNT);
}

/// Returns a disk with a request in flight in a lost back end.
fn disk_with_lost_request(name: &str) -> (DeviceUnderTest<VhostUser>, Service, PathBuf) {
    let path = socket(name);
    let service = disk();
    let back_end = TestBackEnd::start(&path, service.clone(), FEATURES);
    let mut device = start(path.clone(), DeviceKind::Block);
    back_end.hold_requests(true);
    read_sector(&mut device, 0, 1);
    back_end.wait_for_held(1);
    (device, service, path)
}

#[test]
fn a_pause_waits_for_a_new_back_end() {
    let (mut device, service, path) = disk_with_lost_request("pause");
    let mut stopping = device.device.stop();
    assert!(stopping.wait(PATIENCE).is_none());
    let _back_end = TestBackEnd::start(&path, service, FEATURES);
    let queues = stopping.wait(Duration::from_secs(10)).unwrap();
    assert_eq!(queues[0].queue.state().unwrap().position, 1);
    device.answers(0, 1);
    assert_sector(&device, 0, 1);
}

#[test]
fn a_pause_survives_the_loss_of_the_back_end_at_its_stop() {
    let path = socket("loss-at-stop");
    let back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let mut device = start(path, DeviceKind::Block);
    back_end.wait_for_queues(1);
    back_end.hold_requests(true);
    read_sector(&mut device, 0, 1);
    back_end.wait_for_held(1);
    back_end.leave_at_stop();
    let mut stopping = device.device.stop();
    back_end.wait_for_connections(2);
    back_end.hold_requests(false);
    let queues = stopping.wait(Duration::from_secs(10)).unwrap();
    assert_eq!(queues[0].queue.state().unwrap().position, 1);
    device.answers(0, 1);
    assert_sector(&device, 0, 1);
}

/// A process can listen long before it answers, for example while it opens its disks.
#[test]
fn a_silent_back_end_delays_no_reset() {
    let (mut device, service, path) = disk_with_lost_request("silent");
    let silent = UnixListener::bind(&path).unwrap();
    let (connection, _) = silent.accept().unwrap();
    std::thread::sleep(PATIENCE);
    // A pause waits for the back end, but its cancellation does not.
    let mut stopping = device.device.stop();
    assert!(stopping.wait(PATIENCE).is_none());
    let started = Instant::now();
    device.device.cancel_stop(stopping).unwrap();
    device.device.abandon_requests();
    let mut stopping = device.device.stop();
    let queues = stopping.wait(Duration::from_secs(10)).unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));

    // The device keeps its connection, because some back ends exit at the end of the first one.
    device.resume(queues);
    std::thread::sleep(PATIENCE);
    silent.set_nonblocking(true).unwrap();
    assert!(silent.accept().is_err());
    drop((silent, connection));
    let _back_end = TestBackEnd::start(&path, service, FEATURES);
    read_sector(&mut device, 1, 2);
    device.answers(0, 1);
}

#[test]
fn lost_back_ends_cannot_use_up_the_files_of_the_process() {
    let path = socket("many-lost");
    let _back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let device = start(path, DeviceKind::Block);
    let shared = device.device.shared();
    let mut others: Vec<_> = (0..MAX_LOST)
        .map(|_| {
            let (own, other) = UnixStream::pair().unwrap();
            shared.record_loss(Connection::new(own, DEADLINE).give_up());
            other
        })
        .collect();
    let refused = shared.contact().unwrap_err();
    assert!(matches!(refused, BackEndError::StillRunning), "{refused}");
    others.pop();
    shared.contact().unwrap();
}

/// Two back ends with the same request could write in the wrong order.
#[test]
fn a_disk_waits_until_the_failed_back_end_closes_its_connection() {
    let path = socket("still-writing");
    let service = disk();
    let failed = TestBackEnd::start(&path, service.clone(), FEATURES);
    let mut device = start(path.clone(), DeviceKind::Block);
    failed.hold_requests(true);
    read_sector(&mut device, 0, 1);
    failed.wait_for_held(1);
    failed.set_failed(true);
    let back_end = TestBackEnd::start(&path, service, FEATURES);
    std::thread::sleep(PATIENCE);
    assert_eq!(back_end.connection_count(), 0);
    failed.set_failed(false);
    device.answers(0, 1);
    assert_sector(&device, 0, 1);
    assert_eq!(failed.completed_count(), 0);
    assert_eq!(back_end.completed_count(), 1);
}

#[test]
fn a_cancelled_pause_keeps_the_requests_in_flight() {
    let (mut device, service, path) = disk_with_lost_request("cancelled-pause");
    let mut stopping = device.device.stop();
    assert!(stopping.wait(PATIENCE).is_none());
    device.device.cancel_stop(stopping).unwrap();
    let _back_end = TestBackEnd::start(&path, service, FEATURES);
    device.answers(0, 1);
    assert_sector(&device, 0, 1);
    // If the pause continued, the device would stop now.
    std::thread::sleep(PATIENCE);
    read_sector(&mut device, 1, 2);
    device.answers(0, 1);
    assert_sector(&device, 1, 2);
}

#[test]
fn a_reset_does_not_wait_for_a_back_end() {
    let (device, _, _) = disk_with_lost_request("reset");
    device.device.abandon_requests();
    assert_eq!(device.stop().len(), 1);
}

#[test]
fn the_requests_of_the_previous_driver_are_not_repeated() {
    let (device, service, path) = disk_with_lost_request("next-driver");
    device.device.abandon_requests();
    assert_eq!(device.stop().len(), 1);
    let mut device = DeviceUnderTest::start(device.device, FEATURES);
    let back_end = TestBackEnd::start(&path, service, FEATURES);
    // A request before that could take the place of the old one.
    back_end.wait_for_queues(1);
    read_sector(&mut device, 1, 2);
    assert_eq!(device.answers(0, 1).len(), 1);
    assert_sector(&device, 1, 2);
    assert_eq!(back_end.completed_count(), 1);
}

#[test]
fn a_failed_back_end_must_close_its_connection_before_the_next_guest() {
    let path = socket("failed");
    let back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let device = start(path.clone(), DeviceKind::Block);
    back_end.wait_for_queues(1);
    let wait = |duration| {
        let deadline = Instant::now() + duration;
        device.device.wait_for_lost_back_ends(deadline)
    };
    wait(Duration::ZERO).unwrap();
    // The device cannot connect again.
    fs::remove_file(&path).unwrap();
    back_end.set_failed(true);
    wait_until(|| wait(Duration::ZERO).is_err());
    device.device.abandon_requests();
    assert_eq!(device.stop().len(), 1);
    assert!(matches!(wait(PATIENCE), Err(BackEndError::StillRunning)));
    // The back end now detects that the front end has given up.
    back_end.set_failed(false);
    wait(DEADLINE).unwrap();
}

#[test]
fn a_stopped_device_survives_the_loss_of_its_back_end() {
    let path = socket("loss-at-rest");
    let service = disk();
    let back_end = TestBackEnd::start(&path, service.clone(), FEATURES);
    let mut device = start(path.clone(), DeviceKind::Block);
    let queues = device.stop();
    drop(back_end);
    read_sector(&mut device, 0, 6);
    device.resume(queues);
    let _back_end = TestBackEnd::start(&path, service, FEATURES);
    device.answers(0, 1);
    assert_sector(&device, 0, 6);
}

#[test]
fn a_device_without_queues_waits_for_its_driver() {
    let path = socket("without-queues");
    let _back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let device = start(path, DeviceKind::Block);
    let queues = device.stop();
    device.resume(Vec::new());
    assert!(device.stop().is_empty());
    assert!(!device.signal.is_broken());
    // The back end is still connected.
    let mut device = device;
    device.resume(queues);
    read_sector(&mut device, 0, 5);
    device.answers(0, 1);
    assert_sector(&device, 0, 5);
}
