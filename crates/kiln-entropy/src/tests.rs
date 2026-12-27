//! Tests of the device with a simulated driver.

use kiln_virtio::DeviceUnderTest;

use super::*;

const DATA: u64 = DeviceUnderTest::<Entropy>::DATA;

fn start() -> DeviceUnderTest<Entropy> {
    let worker = Worker::start("test").unwrap();
    DeviceUnderTest::start(Entropy::new(Arc::new(worker)), 0)
}

/// Returns the number of bytes written for each of the next requests.
fn written(guest: &mut DeviceUnderTest<Entropy>, count: usize) -> Vec<u32> {
    let answers = guest.answers(0, count);
    answers.into_iter().map(|(_, written)| written).collect()
}

#[test]
fn a_request_is_filled_with_random_bytes() {
    let mut guest = start();
    guest.ask(0, &[], &[(DATA, 32), (DATA + 0x1000, 32)]);
    guest.ask(0, &[], &[(DATA + 0x2000, 64)]);
    assert_eq!(written(&mut guest, 2), [64, 64]);
    let first = [guest.read(DATA, 32), guest.read(DATA + 0x1000, 32)].concat();
    let second = guest.read(DATA + 0x2000, 64);
    // The probability that one of these assertions fails by chance is at most 2^-256.
    assert_ne!(first, second);
    assert_ne!(first[..32], [0; 32]);
    assert_ne!(first[32..], [0; 32]);
    assert_eq!(guest.read(DATA + 32, 32), [0; 32]);
}

#[test]
fn a_request_gets_a_page_at_most_and_none_if_it_is_empty() {
    let mut guest = start();
    guest.ask(0, &[], &[(DATA, 0x2000)]);
    guest.ask(0, &[], &[(DATA, 0)]);
    assert_eq!(written(&mut guest, 2), [4096, 0]);
    assert_eq!(guest.read(DATA + 0x1000, 64), [0; 64]);
}

#[test]
fn many_requests_are_all_answered() {
    let mut guest = start();
    for _ in 0..100 {
        for _ in 0..QUEUE_SIZE {
            guest.ask(0, &[], &[(DATA, 8)]);
        }
        assert_eq!(written(&mut guest, QUEUE_SIZE.into()), [8; 64]);
    }
    let queues = guest.stop();
    assert_eq!(queues[0].queue.state().unwrap().position, 6400);
}

#[test]
fn a_driver_that_breaks_the_rules_is_not_served_any_more() {
    let mut guest = start();
    let end = DeviceUnderTest::<Entropy>::RAM.as_u64();
    guest.ask(0, &[], &[(end - 8, 64)]);
    guest.wait_until_broken();
    guest.ask(0, &[], &[(DATA, 64)]);
    let queues = guest.stop();
    assert!(queues[0].queue.state().is_none());
    assert_eq!(guest.drivers[0].take_used().unwrap(), []);
}
