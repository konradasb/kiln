//! Tests of the log for writes of the back end to the guest memory.

use kiln_memory::GuestMemory;

use super::*;
use crate::message::LOGS_WRITES;

/// The features of a back end that can log its writes.
const LOGGING: u64 = FEATURES | LOGS_WRITES;

/// The size of a page in the log.
const PAGE: u64 = 0x1000;

/// Starts or ends the log, and waits for the back end.
fn log_writes(device: &DeviceUnderTest<VhostUser>, is_logged: bool) {
    let update = device.device.log_writes(is_logged);
    let deadline = Instant::now() + Duration::from_secs(10);
    update.wait_until(deadline).unwrap();
}

/// Starts an entropy source whose memory has a log. Kiln tracks its own writes too.
fn start_with_log(path: PathBuf) -> DeviceUnderTest<VhostUser> {
    let device = start(path, DeviceKind::Entropy);
    device.memory.track_written_pages();
    device.memory.open_write_log().unwrap();
    device
}

/// Has the entropy source fill the page at `address`.
fn fill(device: &mut DeviceUnderTest<VhostUser>, address: u64) {
    device.ask(0, &[], &[(address, 64)]);
    assert_eq!(device.answers(0, 1)[0].1, 64);
}

/// Returns the written pages since the last call.
fn written(memory: &GuestMemory) -> Vec<u64> {
    let ranges = memory.take_written_pages();
    let mut pages = Vec::new();
    for range in ranges {
        let first = range.range.start.as_u64() / PAGE;
        for (word, bits) in (0..).zip(range.pages) {
            let set = (0..64).filter(|bit| bits & 1 << bit != 0);
            pages.extend(set.map(|bit| first + word * 64 + bit));
        }
    }
    pages
}

/// Returns the number of all pages.
fn page_count(memory: &GuestMemory) -> usize {
    let size = memory.regions().map(|(range, _)| range.size.as_u64());
    usize::try_from(size.sum::<u64>() / PAGE).unwrap()
}

#[test]
fn a_running_back_end_starts_and_ends_its_log() {
    let path = socket("log");
    let back_end = TestBackEnd::start(&path, Service::Entropy(1), LOGGING);
    let mut device = start_with_log(path);
    assert!(device.device.can_log_writes());
    fill(&mut device, DATA);

    log_writes(&device, true);
    let _ = written(&device.memory);
    fill(&mut device, DATA + 5 * PAGE);
    // A stop completes the entries.
    let queues = device.stop();
    let used_ring = queues[0].queue.state().unwrap().layout.used;
    let logged = written(&device.memory);
    assert!(logged.contains(&(DATA / PAGE + 5)), "{logged:?}");
    assert!(logged.contains(&(used_ring.as_u64() / PAGE)), "{logged:?}");
    assert!(!logged.contains(&(DATA / PAGE)), "{logged:?}");

    // The log stays active after a pause of the VM.
    device.resume(queues);
    fill(&mut device, DATA + 6 * PAGE);
    let queues = device.stop();
    let logged = written(&device.memory);
    assert!(logged.contains(&(DATA / PAGE + 6)), "{logged:?}");
    device.resume(queues);

    log_writes(&device, false);
    let _ = written(&device.memory);
    fill(&mut device, DATA + 7 * PAGE);
    let _ = device.stop();
    assert!(!written(&device.memory).contains(&(DATA / PAGE + 7)));
    assert_eq!(back_end.connection_count(), 1);
}

#[test]
fn a_log_can_begin_before_the_driver() {
    let path = socket("early-log");
    let _back_end = TestBackEnd::start(&path, Service::Entropy(1), LOGGING);
    let device = VhostUser::connect(settings(path, DeviceKind::Entropy)).unwrap();
    let update = device.log_writes(true);
    update.wait_until(Instant::now()).unwrap();
    // The session starts before the memory has a log. The device then tries again.
    let accepted = device.features();
    let mut device = DeviceUnderTest::start(device, accepted);
    device.memory.track_written_pages();
    device.memory.open_write_log().unwrap();
    fill(&mut device, DATA);
    let _ = device.stop();
    assert!(written(&device.memory).contains(&(DATA / PAGE)));
}

#[test]
fn all_pages_count_as_written_after_a_new_memory_table() {
    let path = socket("log-table");
    let _back_end = TestBackEnd::start(&path, Service::Entropy(1), LOGGING);
    let mut device = start_with_log(path);
    // The back end serves the queue now.
    fill(&mut device, DATA);
    log_writes(&device, true);
    let _ = written(&device.memory);
    let update = device.device.update_memory();
    let deadline = Instant::now() + Duration::from_secs(10);
    update.wait_until(deadline).unwrap();
    assert_eq!(written(&device.memory).len(), page_count(&device.memory));

    // The back end has received the log again.
    fill(&mut device, DATA + 3 * PAGE);
    let _ = device.stop();
    let logged = written(&device.memory);
    assert!(logged.contains(&(DATA / PAGE + 3)), "{logged:?}");
    assert!(logged.len() < page_count(&device.memory));
}

#[test]
fn all_pages_count_as_written_after_a_loss() {
    let path = socket("log-loss");
    let back_end = TestBackEnd::start(&path, Service::Entropy(1), LOGGING);
    let mut device = start_with_log(path.clone());
    // The back end serves the queue now.
    fill(&mut device, DATA);
    log_writes(&device, true);
    let _ = written(&device.memory);
    drop(back_end);
    let back_end = TestBackEnd::start(&path, Service::Entropy(2), LOGGING);
    back_end.wait_for_queues(1);
    assert_eq!(written(&device.memory).len(), page_count(&device.memory));
    fill(&mut device, DATA);
    let _ = device.stop();
    assert!(written(&device.memory).contains(&(DATA / PAGE)));
}

#[test]
fn all_pages_count_as_written_if_the_log_begins_during_a_loss() {
    let path = socket("late-log");
    let back_end = TestBackEnd::start(&path, Service::Entropy(1), LOGGING);
    let mut device = start_with_log(path.clone());
    // The back end serves the queue now.
    fill(&mut device, DATA);
    drop(back_end);
    log_writes(&device, true);
    let _ = written(&device.memory);
    // Until here, a back end that only did not respond could write without a log.
    let back_end = TestBackEnd::start(&path, Service::Entropy(2), LOGGING);
    back_end.wait_for_queues(1);
    assert_eq!(written(&device.memory).len(), page_count(&device.memory));
}

#[test]
fn a_back_end_without_a_log_does_not_serve_while_one_is_needed() {
    let path = socket("no-log");
    let service = Service::Entropy(1);
    let back_end = TestBackEnd::start(&path, service.clone(), LOGGING);
    let mut device = start_with_log(path.clone());
    log_writes(&device, true);
    drop(back_end);
    let missing = protocol::WRITE_LOG;
    let back_end = TestBackEnd::start_without(missing, &path, service, LOGGING);
    // The device tries again and again.
    back_end.wait_for_connections(3);
    assert!(!device.device.can_log_writes());
    assert_eq!(back_end.enabled_queues(), []);

    log_writes(&device, false);
    fill(&mut device, DATA);
}

#[test]
fn a_back_end_needs_both_features_for_a_log() {
    let path = socket("log-features");
    for (missing, offered) in [(0, FEATURES), (protocol::WRITE_LOG, LOGGING)] {
        let service = Service::Entropy(1);
        let _back_end = TestBackEnd::start_without(missing, &path, service, offered);
        let device = VhostUser::connect(settings(path.clone(), DeviceKind::Entropy)).unwrap();
        assert!(!device.can_log_writes());
        device.check_write_log().unwrap_err();
        // The guest does not see the feature.
        assert_eq!(device.features() & LOGS_WRITES, 0);
    }
}
