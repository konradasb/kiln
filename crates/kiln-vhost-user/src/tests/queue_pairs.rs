//! Tests of network cards with several queue pairs.

use kiln_virtio::SessionOrigin;
use kiln_virtio::network_queues::{CONTROL_QUEUE, MULTIQUEUE};

use super::*;

/// The number of queue pairs.
const PAIRS: u16 = 3;

/// The index of the control queue.
const CONTROL: usize = 6;

/// The features of a back end that serves several queue pairs.
const SEVERAL: u64 = FEATURES | MULTIQUEUE;

/// Returns the settings of a network card with this number of queue pairs.
fn card(path: PathBuf, pair_count: u16) -> VhostUserSettings {
    VhostUserSettings {
        queue_count: 2 * pair_count,
        ..settings(path, DeviceKind::Network)
    }
}

/// Sends a command in a control queue, and returns the response.
fn command(device: &mut DeviceUnderTest<VhostUser>, queue: usize, bytes: &[u8]) -> u8 {
    let response = DATA + 0x100;
    device.write(DATA, bytes);
    device.write(response, &[0xff]);
    let size = bytes.len().try_into().unwrap();
    device.ask(queue, &[(DATA, size)], &[(response, 1)]);
    assert_eq!(device.answers(queue, 1)[0].1, 1);
    device.read(response, 1)[0]
}

/// Sends a frame through a queue pair.
fn send_frame(device: &mut DeviceUnderTest<VhostUser>, pair: usize) {
    device.ask(2 * pair + 1, &[(DATA + 0x1000, 64)], &[]);
}

#[test]
fn a_driver_selects_the_queue_pairs() {
    let path = socket("pairs");
    let back_end = TestBackEnd::start(&path, Service::Network, SEVERAL);
    let device = VhostUser::connect(card(path, PAIRS)).unwrap();
    assert_eq!(device.queue_sizes(), [16; CONTROL + 1]);
    let mut registers = [0; 10];
    device.read_configuration(0, &mut registers);
    assert_eq!(registers[8..], PAIRS.to_le_bytes());
    let accepted = device.features();
    assert_eq!(
        accepted & (CONTROL_QUEUE | MULTIQUEUE),
        CONTROL_QUEUE | MULTIQUEUE
    );

    let mut device = DeviceUnderTest::start(device, accepted);
    back_end.wait_for_queues(2);
    assert_eq!(command(&mut device, CONTROL, &[4, 0, 2, 0]), 0);
    // The back end has enabled the pairs before the driver receives the response.
    assert_eq!(back_end.enabled_queues(), [0, 1, 2, 3]);
    assert_eq!(device.device.commanded_settings(), [2, 0]);
    for pair in 0..2 {
        send_frame(&mut device, pair);
        device.answers(2 * pair + 1, 1);
    }
    assert_eq!(command(&mut device, CONTROL, &[4, 0, 1, 0]), 0);
    assert_eq!(back_end.enabled_queues(), [0, 1]);

    // No pair, too many pairs, and a command that does not exist.
    for invalid in [[4, 0, 0, 0], [4, 0, 4, 0], [0, 0, 1, 0]] {
        assert_eq!(command(&mut device, CONTROL, &invalid), 1, "{invalid:?}");
    }
    assert_eq!(device.device.commanded_settings().len(), 0);
    assert!(!device.signal.is_broken());
}

#[test]
fn the_control_queue_moves_if_the_driver_uses_one_pair() {
    let path = socket("one-of-several-pairs");
    let back_end = TestBackEnd::start(&path, Service::Network, SEVERAL);
    let device = VhostUser::connect(card(path, PAIRS)).unwrap();
    let mut device = DeviceUnderTest::start(device, CONTROL_QUEUE);
    back_end.wait_for_queues(2);
    assert_eq!(command(&mut device, 2, &[4, 0, 1, 0]), 0);
    // The device returns the queues without a role too.
    assert_eq!(device.stop().len(), CONTROL + 1);
}

#[test]
fn a_new_back_end_continues_with_the_selected_pairs() {
    let path = socket("pairs-loss");
    let back_end = TestBackEnd::start(&path, Service::Network, SEVERAL);
    let device = VhostUser::connect(card(path.clone(), PAIRS)).unwrap();
    let accepted = device.features();
    let mut device = DeviceUnderTest::start(device, accepted);
    assert_eq!(command(&mut device, CONTROL, &[4, 0, 3, 0]), 0);
    drop(back_end);
    // The driver does not wait for the back end.
    assert_eq!(command(&mut device, CONTROL, &[4, 0, 2, 0]), 0);
    send_frame(&mut device, 1);
    let back_end = TestBackEnd::start(&path, Service::Network, SEVERAL);
    device.answers(3, 1);
    back_end.wait_for_queues(4);
}

#[test]
fn a_restored_card_continues_with_the_selected_pairs() {
    let path = socket("restored-pairs");
    let back_end = TestBackEnd::start(&path, Service::Network, SEVERAL);
    let device = VhostUser::connect(card(path, PAIRS)).unwrap();
    for invalid in [&[0, 0][..], &[4, 0], &[1], &[1, 0, 0]] {
        assert!(!device.restore_commanded_settings(invalid), "{invalid:?}");
    }
    assert!(device.restore_commanded_settings(&[3, 0]));
    let accepted = device.features();
    let device = DeviceUnderTest::start_as(SessionOrigin::Resumed, device, accepted);
    back_end.wait_for_queues(6);

    // The next driver starts with one pair.
    let queues = device.stop();
    device.device.forget_driver();
    device.resume(queues);
    back_end.wait_for_queues(2);
}

#[test]
fn a_violation_in_the_control_queue_does_not_affect_the_pairs() {
    let path = socket("pairs-violation");
    let _back_end = TestBackEnd::start(&path, Service::Network, SEVERAL);
    let device = VhostUser::connect(card(path, PAIRS)).unwrap();
    let accepted = device.features();
    let mut device = DeviceUnderTest::start(device, accepted);
    // The buffer is not in RAM.
    device.ask(CONTROL, &[(1 << 40, 4)], &[(DATA, 1)]);
    device.wait_until_broken();
    assert_eq!(device.stop().len(), CONTROL + 1);
}

#[test]
fn a_back_end_needs_enough_queues() {
    // The back end reports 8 queues. Only one without the feature for several pairs counts them
    // individually.
    for (pair_count, features, is_enough) in [
        (4, FEATURES, true),
        (5, FEATURES, false),
        (8, SEVERAL, true),
        (9, SEVERAL, false),
    ] {
        let path = socket("pairs-count");
        let _back_end = TestBackEnd::start(&path, Service::Network, features);
        let connected = VhostUser::connect(card(path, pair_count));
        assert_eq!(connected.is_ok(), is_enough, "{pair_count}: {connected:?}");
    }
}
