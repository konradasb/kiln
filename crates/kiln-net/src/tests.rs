//! Tests of a device with several queue pairs, with datagram sockets in place of a tap device.

use std::os::unix::net::UnixDatagram;
use std::time::{Duration, Instant};

use kiln_rate_limit::{Rate, RateLimit};
use kiln_units::GuestAddress;
use kiln_vhost::VhostNet;
use kiln_virtio::network_queues::{CONTROL_QUEUE, MULTIQUEUE};
use kiln_virtio::{Buffer, DeviceUnderTest};

use super::*;

/// The number of queue pairs.
const PAIRS: usize = 3;

/// The features that Linux accepts from a device with several queue pairs.
const FEATURES: u64 = CONTROL_QUEUE | MULTIQUEUE | FEATURE_MERGEABLE_BUFFERS;

/// The start of the memory for the tests.
const DATA: u64 = DeviceUnderTest::<Network>::DATA;

/// Returns a device with [`PAIRS`] pairs and this number of workers, and the far ends of the
/// sockets.
fn device(worker_count: usize) -> (Network, Vec<UnixDatagram>) {
    limited_device(worker_count, NetworkLimits::default())
}

/// Returns a device like [`device`] with these rate limits.
fn limited_device(worker_count: usize, limits: NetworkLimits) -> (Network, Vec<UnixDatagram>) {
    let sockets = (0..PAIRS).map(|_| UnixDatagram::pair().unwrap());
    let (mut near, far): (Vec<_>, Vec<_>) = sockets.unzip();
    for socket in &near {
        socket.set_nonblocking(true).unwrap();
    }
    let first = near.remove(0);
    let workers: Vec<_> = (0..worker_count)
        .map(|_| Arc::new(Worker::start("test").unwrap()))
        .collect();
    let workers = workers.iter().cycle().take(PAIRS).cloned().collect();
    let settings = NetworkSettings {
        mac_address: MacAddress::new([2, 0, 0, 0, 0, 1]).unwrap(),
        mtu: None,
    };
    let link = Tap::from_sockets(first, near).into();
    let network = Network::new(workers, link, settings, limits);
    (network, far)
}

/// Sends a command to the control queue, and returns the response.
fn command(guest: &mut DeviceUnderTest<Network>, control: usize, bytes: &[u8]) -> Vec<u8> {
    let size = u64::try_from(bytes.len()).unwrap();
    guest.write(DATA, bytes);
    guest.write(DATA + 0x100, &[0xff]);
    let head = guest.ask(control, &[(DATA, size)], &[(DATA + 0x100, 1)]);
    assert_eq!(guest.answers(control, 1), [(head.into(), 1)]);
    guest.read(DATA + 0x100, 1)
}

#[test]
fn each_pair_uses_its_own_queue_of_the_link() {
    for worker_count in [1, PAIRS] {
        let (device, far) = device(worker_count);
        let mut guest = DeviceUnderTest::start(device, FEATURES);
        assert_eq!(guest.drivers.len(), 2 * PAIRS + 1);
        for (pair, far) in far.iter().enumerate() {
            let number = u8::try_from(pair).unwrap();
            let sent = [[0; 12].as_slice(), &[number; 8]].concat();
            guest.write(DATA, &sent);
            guest.ask(2 * pair + 1, &[(DATA, 20)], &[]);
            guest.answers(2 * pair + 1, 1);
            let mut frame = [0; 64];
            assert_eq!(far.recv(&mut frame).unwrap(), 20);
            assert_eq!(frame[..20], sent);

            guest.ask(2 * pair, &[], &[(DATA + 0x1000, 0x1000)]);
            far.send(&[number; 30]).unwrap();
            assert_eq!(guest.answers(2 * pair, 1), [(0, 30)]);
            assert_eq!(guest.read(DATA + 0x1000 + 12, 18), [number; 18]);
        }
        let activity = guest.device.activity().unwrap();
        assert_eq!(activity.sent.frames.count, 3);
        assert_eq!(activity.received.frames.count, 3);
        assert_eq!(guest.stop().len(), 2 * PAIRS + 1);
    }
}

#[test]
fn a_device_continues_after_starts_without_resources() {
    for worker_count in [1, PAIRS] {
        let (device, far) = device(worker_count);
        let mut guest = DeviceUnderTest::start(device, FEATURES);
        let queues = guest.stop();
        assert!(guest.resume_after_shortages(&queues) > 0);
        for (pair, far) in far.iter().enumerate() {
            guest.ask(2 * pair, &[], &[(DATA + 0x1000, 0x1000)]);
            far.send(&[1; 30]).unwrap();
            assert_eq!(guest.answers(2 * pair, 1), [(0, 30)]);
        }
    }
}

#[test]
fn a_device_announces_its_mac_address() {
    let (device, far) = device(PAIRS);
    // A request before the start applies to the start.
    device.announce();
    let guest = DeviceUnderTest::start(device, FEATURES);
    let mut frame = [0; 128];
    let started = Instant::now();
    for _ in 0..5 {
        assert_eq!(far[0].recv(&mut frame).unwrap(), 12 + 60);
    }
    // The intervals are 50, 100, 200 and 400 ms.
    assert!(started.elapsed() >= Duration::from_millis(700));
    assert_eq!(frame[12..18], [0xff; 6]);
    assert_eq!(frame[18..24], [2, 0, 0, 0, 0, 1]);
    assert_eq!(frame[24..34], [0x80, 0x35, 0, 1, 8, 0, 6, 4, 0, 3]);
    guest.device.announce();
    assert_eq!(far[0].recv(&mut frame).unwrap(), 12 + 60);
    for other in &far[1..] {
        other.set_nonblocking(true).unwrap();
        other.recv(&mut frame).unwrap_err();
    }
}

#[test]
fn a_driver_selects_the_number_of_pairs() {
    let (device, _far) = device(1);
    let mut registers = [0; 4];
    device.read_configuration(8, &mut registers[..2]);
    assert_eq!(registers, [3, 0, 0, 0]);
    let mut guest = DeviceUnderTest::start(device, FEATURES);
    let control = 2 * PAIRS;
    assert_eq!(guest.device.commanded_settings().len(), 0);
    assert_eq!(command(&mut guest, control, &[4, 0, 2, 0]), [0]);
    assert_eq!(guest.device.commanded_settings(), [2, 0]);
    // No pair, too many pairs, commands that do not exist, and one that is too short.
    let invalid: [&[u8]; 5] = [
        &[4, 0, 0, 0],
        &[4, 0, 4, 0],
        &[4, 1, 1, 0],
        &[0, 0, 1, 0],
        &[4],
    ];
    for bytes in invalid {
        assert_eq!(command(&mut guest, control, bytes), [1], "{bytes:?}");
    }
    // A command without room for the response is ignored.
    guest.write(DATA, &[4, 0, 3, 0]);
    let head = guest.ask(control, &[(DATA, 4)], &[]);
    assert_eq!(guest.answers(control, 1), [(head.into(), 0)]);
    assert!(!guest.signal.is_broken());

    // The next driver starts with one pair.
    drop(guest.stop());
    guest.device.forget_driver();
    assert_eq!(guest.device.commanded_settings().len(), 0);
}

#[test]
fn many_commands_need_one_notification() {
    let (device, _far) = device(1);
    let mut guest = DeviceUnderTest::start(device, FEATURES);
    let control = 2 * PAIRS;
    guest.write(DATA, &[4, 0, 2, 0]);
    let buffer = |address, size| Buffer {
        address: GuestAddress::new(address),
        size: ByteSize::from_bytes(size),
    };
    // One pass executes fewer commands.
    for _ in 0..40 {
        let (command, response) = (buffer(DATA, 4), buffer(DATA + 0x100, 1));
        guest.drivers[control].add(&[command], &[response]).unwrap();
    }
    guest.notify(control);
    assert_eq!(guest.answers(control, 40).len(), 40);
}

#[test]
fn a_violation_of_the_protocol_ends_the_transfers() {
    let (device, far) = device(1);
    let mut guest = DeviceUnderTest::start(device, FEATURES);
    // The buffer has no room for the virtio header.
    guest.ask(0, &[], &[(DATA, 11)]);
    guest.wait_until_broken();
    guest.ask(1, &[(DATA + 0x1000, 20)], &[]);
    let wait = Duration::from_millis(50);
    far[0].set_read_timeout(Some(wait)).unwrap();
    far[0].recv(&mut [0; 64]).unwrap_err();
    assert_eq!(guest.stop().len(), 2 * PAIRS + 1);
}

#[test]
fn the_control_queue_moves_if_the_driver_uses_one_pair() {
    let (device, _far) = device(1);
    let mut guest = DeviceUnderTest::start(device, CONTROL_QUEUE);
    assert_eq!(command(&mut guest, 2, &[4, 0, 1, 0]), [0]);
    // The device returns the queues without a role too.
    assert_eq!(guest.stop().len(), 2 * PAIRS + 1);
}

#[test]
fn a_snapshot_contains_the_selected_pairs() {
    let (device, _far) = device(1);
    for valid in [&[3, 0][..], &[]] {
        assert!(device.restore_commanded_settings(valid));
        assert_eq!(device.commanded_settings(), valid);
    }
    for invalid in [&[0, 0][..], &[4, 0], &[1], &[1, 0, 0]] {
        assert!(!device.restore_commanded_settings(invalid), "{invalid:?}");
    }
}

#[test]
fn frames_continue_after_the_removal_of_a_limit() {
    let one_byte_per_second = RateLimit {
        bandwidth: Some(Rate {
            per_second: 1.try_into().unwrap(),
            burst: Some(0),
        }),
        operations: None,
    };
    let limits = NetworkLimits {
        receive: RateLimits::new(one_byte_per_second, None),
        send: RateLimits::new(one_byte_per_second, None),
    };
    let (device, far) = limited_device(1, limits);
    let mut guest = DeviceUnderTest::start(device, FEATURES);
    let mut frame = [0; 128];
    guest.write(DATA, &[0; 12 + 60]);
    // The first frame in each direction exceeds the limit for a minute.
    for _ in 0..2 {
        guest.ask(0, &[], &[(DATA + 0x1000, 0x1000)]);
        far[0].send(&[1; 12 + 60]).unwrap();
        guest.ask(1, &[(DATA, 12 + 60)], &[]);
    }
    assert_eq!(guest.answers(0, 1).len(), 1);
    assert_eq!(guest.answers(1, 1).len(), 1);
    far[0].recv(&mut frame).unwrap();
    let wait = Duration::from_millis(50);
    far[0].set_read_timeout(Some(wait)).unwrap();
    far[0].recv(&mut frame).unwrap_err();

    let started = Instant::now();
    far[0].set_read_timeout(None).unwrap();
    guest
        .device
        .limits()
        .receive
        .own()
        .change(RateLimit::default());
    guest
        .device
        .limits()
        .send
        .own()
        .change(RateLimit::default());
    guest.device.apply_limits();
    assert_eq!(guest.answers(0, 1).len(), 1);
    assert_eq!(guest.answers(1, 1).len(), 1);
    assert_eq!(far[0].recv(&mut frame).unwrap(), 12 + 60);
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn a_failed_start_of_the_kernel_loses_no_position() {
    let (device, far) = device(1);
    let device = device
        .with_vhost(vec![VhostNet::failing_after_one_chain()])
        .unwrap();
    // The kernel must not start before the queue has chains.
    device.suspend_vhost().unwrap();
    let mut guest = DeviceUnderTest::start(device, FEATURES);
    let buffers = [DATA, DATA + 0x1000];
    let heads = buffers.map(|buffer| guest.ask(0, &[], &[(buffer, 0x1000)]));
    let queues = guest.stop();
    guest.device.resume_vhost();
    // The new task tries to start the kernel before it receives a frame.
    guest.resume(queues);
    far[0].send(&[7; 30]).unwrap();
    // The kernel has returned the first chain, whose entry in the used ring is still zero.
    assert_eq!(heads[0], 0);
    assert_eq!(guest.answers(0, 2), [(0, 0), (heads[1].into(), 30)]);
    assert_eq!(guest.read(buffers[0] + 12, 18), [0; 18]);
    assert_eq!(guest.read(buffers[1] + 12, 18), [7; 18]);

    guest.write(DATA, &[0; 20]);
    guest.ask(1, &[(DATA, 20)], &[]);
    guest.answers(1, 1);
    assert_eq!(far[0].recv(&mut [0; 64]).unwrap(), 20);
    assert!(!guest.signal.is_broken());
}
