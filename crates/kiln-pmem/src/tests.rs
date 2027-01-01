//! Tests of the device with a simulated driver.

use std::fs::{self, File};
use std::io;
use std::num::NonZeroU64;
use std::time::{Duration, Instant};

use kiln_image::{ImageAccess, WhenInUse};
use kiln_rate_limit::Rate;
use kiln_test_files::TestDirectory;
use kiln_units::{ByteSize, GuestAddress};
use kiln_virtio::DeviceUnderTest;

use super::*;

const DATA: u64 = DeviceUnderTest::<Pmem>::DATA;

/// Almost as many requests as the queue has space for, with two descriptors each.
const MANY: usize = 60;

/// The address of the response to the request with this number.
fn answer_at(number: u64) -> u64 {
    DATA + 0x1000 + number * 8
}

/// The addresses that the device reports.
const RANGE: RamRange = RamRange {
    start: GuestAddress::new(0x1_4000_0000),
    size: ByteSize::from_mib(2),
};

/// Returns a limit of the syncs per second, without a burst.
fn syncs(per_second: u64) -> RateLimit {
    RateLimit {
        bandwidth: None,
        operations: Some(Rate {
            per_second: NonZeroU64::new(per_second).unwrap(),
            burst: Some(1),
        }),
    }
}

/// Starts a device for a file that is removed immediately.
fn start(access: ImageAccess, limit: RateLimit) -> DeviceUnderTest<Pmem> {
    let directory = TestDirectory::new("pmem");
    let path = directory.join("image");
    fs::write(&path, [1; 512]).unwrap();
    start_with(Image::open(&path, access).unwrap(), limit)
}

/// Starts a device for an image.
fn start_with(image: Image, limit: RateLimit) -> DeviceUnderTest<Pmem> {
    let worker = Arc::new(Worker::start("test").unwrap());
    DeviceUnderTest::start(Pmem::new(worker, image, RANGE, limit), 0)
}

/// Starts a device for a passed file. The VMM and the guest share the open file, for which the host
/// reports lost data only once.
fn start_passed() -> DeviceUnderTest<Pmem> {
    let directory = TestDirectory::new("pmem");
    let path = directory.join("image");
    fs::write(&path, [1; 512]).unwrap();
    let file = File::options().read(true).write(true).open(&path).unwrap();
    let image = Image::from_file(file, ImageAccess::ReadWrite, WhenInUse::Refuse).unwrap();
    start_with(image, RateLimit::default())
}

/// Sends requests of these types, and returns the status of each response.
fn ask(guest: &mut DeviceUnderTest<Pmem>, kinds: &[u32]) -> Vec<u32> {
    send(guest, kinds);
    responses(guest, kinds.len())
}

/// Sends requests of these types.
fn send(guest: &mut DeviceUnderTest<Pmem>, kinds: &[u32]) {
    for (number, kind) in (0..).zip(kinds) {
        guest.write(answer_at(number), &[0xff; 4]);
        guest.write(DATA + number * 8, &kind.to_le_bytes());
        guest.ask(0, &[(DATA + number * 8, 4)], &[(answer_at(number), 4)]);
    }
}

/// Waits for the responses to this number of requests, and returns the status of each.
fn responses(guest: &mut DeviceUnderTest<Pmem>, count: usize) -> Vec<u32> {
    let answers = guest.answers(0, count);
    assert!(answers.iter().all(|(_, written)| *written == 4));
    let status = |number| {
        let bytes = guest.read(answer_at(number), 4);
        u32::from_le_bytes(bytes.try_into().unwrap())
    };
    (0..).take(count).map(status).collect()
}

#[test]
fn the_registers_contain_the_address_and_the_size() {
    let guest = start(ImageAccess::ReadOnly, RateLimit::default());
    let mut registers = [0xff; 20];
    guest.device.read_configuration(0, &mut registers);
    assert_eq!(registers[..8], RANGE.start.as_u64().to_le_bytes());
    assert_eq!(registers[8..16], RANGE.size.as_u64().to_le_bytes());
    assert_eq!(registers[16..], [0xff; 4]);
}

#[test]
fn flushes_succeed_and_unknown_requests_fail() {
    for access in [ImageAccess::ReadOnly, ImageAccess::ReadWrite] {
        let mut guest = start(access, RateLimit::default());
        assert_eq!(ask(&mut guest, &[0]), [0]);
        assert_eq!(ask(&mut guest, &[0, 1, 0, u32::MAX]), [0, 1, 0, 1]);
        assert_eq!(ask(&mut guest, &[0; MANY]), [0; MANY]);
    }
}

#[test]
fn a_flush_reports_an_error_that_a_sync_of_the_vmm_has_consumed() {
    let mut guest = start_passed();
    assert_eq!(ask(&mut guest, &[0]), [0]);
    let synced = guest.device.image().synced_file().unwrap();
    synced
        .sync_with(|_| Err(io::ErrorKind::Other.into()))
        .unwrap_err();
    assert_eq!(ask(&mut guest, &[0]), [1]);
}

/// The driver learns of a failed flush before the device takes later requests, so the device need not
/// remember the failure if it can no longer answer them.
#[test]
fn a_failed_flush_is_answered_before_a_later_violation() {
    let mut guest = start_passed();
    let synced = Arc::clone(guest.device.image().synced_file().unwrap());
    // The flush waits for the end of the sync, so the driver can submit more requests meanwhile.
    let lost = synced.sync_with(|_| {
        send(&mut guest, &[0]);
        let deadline = Instant::now() + Duration::from_secs(20);
        while guest.drivers[0].device_wants().unwrap().1 != 1 {
            assert!(
                Instant::now() < deadline,
                "the device has not taken the flush"
            );
        }
        guest.ask(0, &[(DATA, 4)], &[]);
        Err(io::ErrorKind::Other.into())
    });
    lost.unwrap_err();
    guest.wait_until_broken();
    assert_eq!(responses(&mut guest, 1), [1]);
}

#[test]
fn a_full_queue_is_served_completely() {
    let mut guest = start(ImageAccess::ReadWrite, RateLimit::default());
    guest.write(DATA, &0_u32.to_le_bytes());
    let head = guest.ask(0, &[(DATA, 4)], &[(DATA + 8, 4)]);
    assert_eq!(guest.answers(0, 1).len(), 1);
    // The specification forbids a chain that is available several times, but the queue has too few
    // descriptors for so many chains.
    let count = usize::from(QUEUE_SIZE);
    for _ in 0..2 {
        for _ in 0..count {
            guest.drivers[0].make_available(head).unwrap();
        }
        guest.notify(0);
        let answers = guest.answers(0, count);
        assert_eq!(answers, vec![(head.into(), 4); count]);
    }
    assert!(!guest.signal.is_broken());
}

#[test]
fn syncs_beyond_the_rate_limit_wait() {
    let mut guest = start(ImageAccess::ReadWrite, syncs(10));
    let started = Instant::now();
    for _ in 0..4 {
        assert_eq!(ask(&mut guest, &[0]), [0]);
    }
    assert!(started.elapsed() >= Duration::from_millis(200));
}

#[test]
fn all_requests_during_a_pause_wait_for_the_same_sync() {
    let mut guest = start(ImageAccess::ReadWrite, syncs(1));
    exceed_limit(&guest);
    send(&mut guest, &[0; MANY]);
    wait_for_pause(&guest);
    guest.device.limits().own().change(RateLimit::default());
    guest.device.apply_limits();
    assert_eq!(responses(&mut guest, MANY), [0; MANY]);
    assert_eq!(guest.device.activity().syncs, 1);
}

/// Uses a limit of one sync per second for the next minute, which is longer than a test waits for
/// anything.
fn exceed_limit(guest: &DeviceUnderTest<Pmem>) {
    for _ in 0..=60 {
        guest.device.limits().spend(ByteSize::ZERO);
    }
}

/// Waits until the limit delays a request.
fn wait_for_pause(guest: &DeviceUnderTest<Pmem>) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while guest.device.activity().throttled.is_zero() {
        assert!(Instant::now() < deadline);
    }
}

#[test]
fn a_changed_rate_limit_applies_to_waiting_requests() {
    let mut guest = start(ImageAccess::ReadWrite, syncs(1));
    exceed_limit(&guest);
    send(&mut guest, &[0]);
    wait_for_pause(&guest);
    guest.device.limits().own().change(syncs(1000));
    guest.device.apply_limits();
    assert_eq!(guest.answers(0, 1).len(), 1);
    let throttled = guest.device.activity().throttled;
    assert!(throttled < Duration::from_secs(40), "{throttled:?}");
    assert!(!throttled.is_zero());
}

#[test]
fn syncs_are_counted_and_not_requests() {
    let mut guest = start(ImageAccess::ReadWrite, RateLimit::default());
    guest.write(DATA, &0_u32.to_le_bytes());
    let head = guest.ask(0, &[(DATA, 4)], &[(DATA + 8, 4)]);
    assert_eq!(guest.answers(0, 1).len(), 1);
    assert_eq!(guest.device.activity().syncs, 1);
    for _ in 0..QUEUE_SIZE {
        guest.drivers[0].make_available(head).unwrap();
    }
    guest.notify(0);
    assert_eq!(guest.answers(0, QUEUE_SIZE.into()).len(), 128);
    let activity = guest.device.activity();
    assert!((2..129).contains(&activity.syncs), "{activity:?}");
    assert_eq!(activity.failures, 0);
    // A request of an unknown type needs no sync, and neither does a read-only image.
    assert_eq!(ask(&mut guest, &[1]), [1]);
    assert_eq!(guest.device.activity().syncs, activity.syncs);
    let mut guest = start(ImageAccess::ReadOnly, RateLimit::default());
    assert_eq!(ask(&mut guest, &[0]), [0]);
    assert_eq!(guest.device.activity(), PmemActivity::default());
}

#[test]
fn a_driver_that_breaks_the_rules_is_not_served_any_more() {
    /// Buffers of a chain, each as an address and a size.
    type Buffers = &'static [(u64, u64)];
    const END: u64 = DeviceUnderTest::<Pmem>::RAM.as_u64();
    let chains: [(Buffers, Buffers); 4] = [
        (&[(DATA, 4)], &[]),
        (&[(DATA, 3)], &[(DATA, 4)]),
        (&[(DATA, 4)], &[(DATA, 3)]),
        (&[(END - 2, 4)], &[(DATA, 4)]),
    ];
    for (readable, writable) in chains {
        let mut guest = start(ImageAccess::ReadWrite, RateLimit::default());
        guest.ask(0, readable, writable);
        guest.wait_until_broken();
        guest.ask(0, &[(DATA, 4)], &[(DATA + 8, 4)]);
        drop(guest.stop());
        assert_eq!(guest.drivers[0].take_used().unwrap(), []);
    }
}

#[test]
fn a_session_continues_after_a_pause() {
    let mut guest = start(ImageAccess::ReadWrite, RateLimit::default());
    assert_eq!(ask(&mut guest, &[0]), [0]);
    let queues = guest.stop();
    guest.resume(queues);
    assert_eq!(ask(&mut guest, &[0, 0]), [0, 0]);
}
