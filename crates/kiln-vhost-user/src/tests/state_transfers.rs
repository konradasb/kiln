//! Tests of the transfer of the state between back ends.

use kiln_units::ByteSize;

use super::*;
use crate::test_back_end::StateFault;

/// The maximum size of a state.
const MAX_SIZE: ByteSize = ByteSize::from_mib(1);

/// The index of the queue with the output of the guest.
const OUTPUT: usize = 1;

/// Returns a console with this text.
fn console(text: &[u8]) -> (Service, Arc<Mutex<Vec<u8>>>) {
    let text = Arc::new(Mutex::new(text.to_vec()));
    (Service::Console(Arc::clone(&text)), text)
}

/// Returns a deadline that a working back end does not reach.
fn later() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

/// Has the guest write a text to the console.
fn print(device: &mut DeviceUnderTest<VhostUser>, text: &[u8]) {
    device.write(DATA, text);
    let size = u64::try_from(text.len()).unwrap();
    device.ask(OUTPUT, &[(DATA, size)], &[]);
    device.answers(OUTPUT, 1);
}

#[test]
fn another_back_end_continues_with_the_state() {
    let path = socket("state");
    // The state is larger than the buffer of a socket.
    let earlier = vec![b'x'; (1 << 20) - 3];
    let (service, _) = console(&earlier);
    let _back_end = TestBackEnd::start(&path, service, FEATURES);
    let mut device = start(path, DeviceKind::Console);
    print(&mut device, b"abc");
    let queues = device.stop();
    let state = device.device.save_state(MAX_SIZE, later()).unwrap();
    assert_eq!(state, [&earlier[..], b"abc"].concat());

    // The device continues after the transfer.
    device.resume(queues);
    print(&mut device, b"d");

    let path = socket("state-of-other");
    let (service, text) = console(b"other");
    let _other = TestBackEnd::start(&path, service, FEATURES);
    let other = VhostUser::connect(settings(path, DeviceKind::Console)).unwrap();
    other.load_state(&state, later()).unwrap();
    let accepted = other.features();
    let mut other = DeviceUnderTest::start(other, accepted);
    print(&mut other, b"e");
    assert_eq!(*text.lock().unwrap(), [&state[..], b"e"].concat());
}

#[test]
fn an_empty_state_is_valid() {
    let path = socket("empty-state");
    let (service, text) = console(b"");
    let _back_end = TestBackEnd::start(&path, service, FEATURES);
    let device = VhostUser::connect(settings(path, DeviceKind::Console)).unwrap();
    assert_eq!(device.save_state(MAX_SIZE, later()).unwrap(), []);
    device.load_state(&[], later()).unwrap();
    assert_eq!(text.lock().unwrap().len(), 0);
}

#[test]
fn a_device_continues_after_a_failed_transfer() {
    let path = socket("state-faults");
    let (service, text) = console(b"");
    let back_end = TestBackEnd::start(&path, service, FEATURES);
    let mut device = start(path, DeviceKind::Console);
    print(&mut device, b"abc");
    let faults = [
        StateFault::Rejected,
        StateFault::OwnFile,
        StateFault::Stalled,
        StateFault::Failed,
    ];
    for fault in faults {
        back_end.set_state_fault(Some(fault));
        let queues = device.stop();
        let deadline = Instant::now() + Duration::from_millis(100);
        let error = device.device.save_state(MAX_SIZE, deadline).unwrap_err();
        let is_expected = match fault {
            StateFault::Rejected | StateFault::Failed => {
                matches!(error, BackEndError::Rejected { .. })
            }
            StateFault::OwnFile | StateFault::Stalled => {
                matches!(error, BackEndError::StateTransfer { .. })
            }
            StateFault::Silent => unreachable!("a late reply ends the connection"),
        };
        assert!(is_expected, "{fault:?}: {error}");
        back_end.set_state_fault(None);
        device.resume(queues);
        print(&mut device, b"d");
    }
    // A state above the limit is a fault too.
    let queues = device.stop();
    let max_size = ByteSize::from_bytes(6);
    let error = device.device.save_state(max_size, later()).unwrap_err();
    assert!(matches!(error, BackEndError::StateTransfer { .. }));
    let state = device.device.save_state(ByteSize::from_bytes(7), later());
    assert_eq!(state.unwrap(), b"abcdddd");
    device.resume(queues);
    print(&mut device, b"e");
    assert_eq!(*text.lock().unwrap(), b"abcdddde");
    assert_eq!(back_end.connection_count(), 1);
}

#[test]
fn a_late_reply_is_not_mistaken_for_another() {
    let path = socket("late-reply");
    let (service, _) = console(b"");
    let back_end = TestBackEnd::start(&path, service, FEATURES);
    let mut device = start(path, DeviceKind::Console);
    let queues = device.stop();
    back_end.set_state_fault(Some(StateFault::Silent));
    let deadline = Instant::now() + Duration::from_millis(100);
    let error = device.device.save_state(MAX_SIZE, deadline).unwrap_err();
    assert!(matches!(error, BackEndError::Timeout { .. }), "{error}");
    back_end.set_state_fault(None);
    let error = device.device.save_state(MAX_SIZE, later()).unwrap_err();
    assert!(matches!(error, BackEndError::Closed), "{error}");
    // The device continues over a new connection.
    device.resume(queues);
    print(&mut device, b"abc");
    assert_eq!(back_end.connection_count(), 2);
}

#[test]
fn a_rejected_state_is_an_error() {
    let path = socket("rejected-state");
    let (service, _) = console(b"");
    let back_end = TestBackEnd::start(&path, service, FEATURES);
    let device = VhostUser::connect(settings(path, DeviceKind::Console)).unwrap();
    back_end.set_state_fault(Some(StateFault::Failed));
    let error = device.load_state(b"abc", later()).unwrap_err();
    assert!(matches!(error, BackEndError::Rejected { .. }), "{error}");
}

#[test]
fn a_state_needs_a_back_end_that_can_transfer_it() {
    let path = socket("no-state");
    let missing = protocol::DEVICE_STATE;
    let (service, _) = console(b"");
    let _back_end = TestBackEnd::start_without(missing, &path, service, FEATURES);
    let device = VhostUser::connect(settings(path, DeviceKind::Console)).unwrap();
    for error in [
        device.check_state_transfer().unwrap_err(),
        device.save_state(MAX_SIZE, later()).unwrap_err(),
        device.load_state(&[], later()).unwrap_err(),
    ] {
        assert!(matches!(error, BackEndError::Unsupported { .. }));
    }
}

#[test]
fn the_state_of_a_lost_back_end_is_unknown() {
    let path = socket("lost-state");
    let (service, _) = console(b"");
    let back_end = TestBackEnd::start(&path, service, FEATURES);
    let device = start(path, DeviceKind::Console);
    drop(back_end);
    let _ = device.stop();
    let error = device.device.save_state(MAX_SIZE, later()).unwrap_err();
    assert!(matches!(error, BackEndError::Closed), "{error}");
}
