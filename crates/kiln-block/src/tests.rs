//! Tests of the device with a simulated driver.

use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;
use std::time::{Duration, Instant};
use std::{env, io, process, thread};

use kiln_image::{ImageError, WhenInUse};
use kiln_memory::{MemoryError, RamRange, WithheldMemory};
use kiln_metrics::Traffic;
use kiln_rate_limit::{Rate, RateLimit};
use kiln_units::{ByteSize, GuestAddress};
use kiln_virtio::DeviceUnderTest;
use proptest::prelude::*;

use super::*;

mod attached_files;
mod clearing;
mod direct_io;
mod failed_writes;
mod forks;
mod formatted_images;
mod memory_files;
mod migrating_disks;
mod open_flushes;
mod overlays;
mod parts_ahead;
mod passed_files;
mod resizing;
mod running_copies;
mod saved_disks;
mod served_disks;
mod served_layers;
mod several_queues;
mod synchronous_requests;
mod temporary_overlays;

type Guest = DeviceUnderTest<Block>;
type AddressAndSize = (u64, u64);

const DATA: u64 = Guest::DATA;
const SECTOR: usize = 512;
const SECTOR_COUNT: usize = 256;

const READ: u32 = 0;
const WRITE: u32 = 1;
const FLUSH: u32 = 4;
const READ_ID: u32 = 8;
const DISCARD: u32 = 11;
const WRITE_ZEROES: u32 = 13;

const METHODS: &[IoMethod] = &[
    IoMethod::IoUring,
    IoMethod::SynchronousWrites,
    IoMethod::Synchronous,
];

/// The maximum time for any condition.
const DEADLINE: Duration = Duration::from_secs(60);

const DONE: u8 = 0;
const FAILED: u8 = 1;
const UNSUPPORTED: u8 = 2;

/// Returns a source of rings for a disk of a test.
fn rings() -> Arc<RingSupply> {
    Arc::new(RingSupply::until_confinement())
}

/// An image file that is deleted at the end of the test, and the method for requests to it.
struct Image(PathBuf, IoMethod);

impl Image {
    /// Creates an image in which every byte of a sector is the number of the sector.
    fn new() -> Self {
        Self::in_directory(&env::temp_dir())
    }

    fn in_directory(directory: &Path) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("kiln-block-test-{}-{number}", process::id());
        let path = directory.join(name);
        fs::write(&path, content()).unwrap();
        Self(path, IoMethod::IoUring)
    }

    /// Creates the image for a disk that uses this method.
    fn with_method(method: IoMethod) -> Self {
        let mut image = Self::new();
        image.1 = method;
        image
    }

    fn open(&self, access: ImageAccess) -> Result<Disk, DiskError> {
        Ok(Disk::open(&self.0, access, "disk0")?)
    }

    fn start(&self, access: ImageAccess, features: u64) -> Guest {
        self.start_limited(access, features, RateLimits::default())
    }

    fn start_limited(&self, access: ImageAccess, features: u64, limits: RateLimits) -> Guest {
        let worker = Arc::new(Worker::start("test").unwrap());
        let block = Block::new(
            vec![worker],
            self.open(access).unwrap(),
            self.1,
            rings(),
            limits,
        )
        .unwrap();
        Guest::start(block, features)
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let _ = fs::remove_file(self.overlay());
        let forks = [
            "parent", "child", "merged", "upper", "second", "third", "fourth",
        ];
        for name in forks {
            let _ = fs::remove_file(self.new_overlay(name));
        }
    }
}

fn content() -> Vec<u8> {
    let sectors = (0..=u8::MAX).map(|number| [number; SECTOR]);
    sectors.collect::<Vec<_>>().concat()
}

/// Submits a request with the header at `DATA`, the data at the next page, and the status in the
/// last byte of the first page. Returns the status and the number of written bytes.
fn ask(guest: &mut Guest, kind: u32, sector: u64, readable: u64, writable: u64) -> (u8, u32) {
    let header = [kind.to_le_bytes(), [0; 4]].concat();
    guest.write(DATA, &[header, sector.to_le_bytes().to_vec()].concat());
    guest.write(DATA + 0xfff, &[0xff]);
    let readable = [(DATA, 16), (DATA + 0x1000, readable)];
    let writable = [(DATA + 0x1000, writable), (DATA + 0xfff, 1)];
    guest.ask(0, &readable, &writable);
    let written = guest.answers(0, 1)[0].1;
    (guest.read(DATA + 0xfff, 1)[0], written)
}

#[test]
fn reads_and_writes_reach_the_file() {
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    assert_eq!(ask(&mut guest, READ, 3, 0, 1024), (DONE, 1025));
    assert_eq!(guest.read(DATA + 0x1000, SECTOR), [3; SECTOR]);
    assert_eq!(guest.read(DATA + 0x1200, SECTOR), [4; SECTOR]);

    guest.write(DATA + 0x1000, &[0xaa; SECTOR]);
    assert_eq!(ask(&mut guest, WRITE, 7, 512, 0), (DONE, 1));
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    let mut expected = content();
    expected[7 * SECTOR..8 * SECTOR].fill(0xaa);
    assert!(fs::read(&image.0).unwrap() == expected);
}

#[test]
fn a_driver_without_flush_receives_durable_writes() {
    for method in METHODS {
        let image = Image::with_method(*method);
        let mut guest = image.start(ImageAccess::ReadWrite, 0);
        guest.write(DATA + 0x1000, &[0xaa; SECTOR]);
        assert_eq!(ask(&mut guest, WRITE, 0, 512, 0), (DONE, 1));
        assert_eq!(fs::read(&image.0).unwrap()[..SECTOR], [0xaa; SECTOR]);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_write_waits_for_withheld_memory_and_fails_if_it_is_lost() {
    // Behind the other memory of the driver, and across a page boundary.
    const LATE: u64 = 0x20_0000;
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let late = RamRange {
        start: GuestAddress::new(LATE),
        size: ByteSize::from_mib(2),
    };
    let withheld = WithheldMemory::new(&guest.memory, &[late]).unwrap();
    guest.memory.declare_withheld();
    let header = [WRITE.to_le_bytes(), [0; 4], [0; 4], [0; 4]].concat();
    guest.write(DATA, &header);
    // A write with available data succeeds.
    guest.write(DATA + 0x1000, &[0xaa; SECTOR]);
    guest.ask(0, &[(DATA, 16), (DATA + 0x1000, 512)], &[(DATA + 0xfff, 1)]);
    guest.answers(0, 1);
    assert_eq!(guest.read(DATA + 0xfff, 1), [DONE]);
    let before = fs::read(&image.0).unwrap();
    assert_eq!(before[..SECTOR], [0xaa; SECTOR]);

    let memory = guest.memory.clone();
    let host = thread::spawn(move || {
        while withheld.take_wanted().is_none() {
            thread::sleep(Duration::from_millis(1));
        }
        let cause = io::Error::other("removed by the test");
        memory.declare_lost(Arc::new(MemoryError::Host {
            action: "find",
            size: late.size,
            source: cause,
        }));
        // The lost data reads as zeros.
        drop(withheld);
    });
    guest.ask(0, &[(DATA, 16), (LATE + 0xe00, 1024)], &[(DATA + 0xfff, 1)]);
    guest.answers(0, 1);
    host.join().unwrap();
    assert_eq!(guest.read(DATA + 0xfff, 1), [FAILED]);
    assert!(fs::read(&image.0).unwrap() == before);
}

#[test]
fn invalid_requests_fail() {
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let last = u64::try_from(SECTOR_COUNT).unwrap() - 1;
    assert_eq!(ask(&mut guest, READ, last, 0, 512), (DONE, 513));
    // Beyond the end by one and by many sectors, and a partial sector.
    for (sector, size) in [(last, 1024), (u64::MAX, 512), (1 << 55, 512), (0, 100)] {
        assert_eq!(ask(&mut guest, READ, sector, 0, size), (FAILED, 0));
        assert_eq!(ask(&mut guest, WRITE, sector, size, 0), (FAILED, 0));
    }
    assert_eq!(ask(&mut guest, READ, last + 1, 0, 0), (DONE, 1));
    assert_eq!(ask(&mut guest, 99, 0, 0, 512), (UNSUPPORTED, 0));
    assert!(fs::read(&image.0).unwrap() == content());
    let failures = |guest: &Guest| {
        let activity = guest.device.activity();
        (activity.invalid_requests, activity.failures)
    };
    assert_eq!(failures(&guest), (8, 0));

    // Another process truncates the file.
    File::options()
        .write(true)
        .open(&image.0)
        .unwrap()
        .set_len(612)
        .unwrap();
    assert_eq!(ask(&mut guest, READ, 9, 0, 512).0, FAILED);
    assert_eq!(ask(&mut guest, READ, 1, 0, 512).0, FAILED);
    assert_eq!(ask(&mut guest, READ, 0, 0, 512).0, DONE);
    assert_eq!(failures(&guest), (8, 2));
}

#[test]
fn a_chain_can_be_available_twice() {
    // The specification forbids this. The device has separate buffers for each of the two requests,
    // which stay valid until the completion.
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let header = [READ.to_le_bytes(), [0; 4]].concat();
    guest.write(DATA, &[header, 3_u64.to_le_bytes().to_vec()].concat());
    let writable = [(DATA + 0x1000, 0x1000), (DATA + 0xfff, 1)];
    let head = guest.ask(0, &[(DATA, 16)], &writable);
    for _ in 0..20 {
        guest.drivers[0].make_available(head).unwrap();
        guest.notify(0);
        let expected = [(u32::from(head), 0x1001); 2];
        assert_eq!(guest.answers(0, 2), expected);
        assert_eq!(guest.read(DATA + 0x1000, SECTOR), [3; SECTOR]);
        guest.drivers[0].make_available(head).unwrap();
    }
    guest.notify(0);
    guest.answers(0, 1);
}

#[test]
fn requests_beyond_the_rate_limit_stay_in_the_queue() {
    let image = Image::new();
    let rate = |per_second: u64| {
        let rate = Rate {
            per_second: per_second.try_into().unwrap(),
            burst: Some(0),
        };
        RateLimits::new(
            RateLimit {
                operations: Some(rate),
                ..RateLimit::default()
            },
            None,
        )
    };
    let mut guest = image.start_limited(ImageAccess::ReadWrite, FEATURE_FLUSH, rate(50));
    let started = Instant::now();
    for sector in [3, 4, 5, 6] {
        let expected = [u8::try_from(sector).unwrap(); SECTOR];
        assert_eq!(ask(&mut guest, READ, sector, 0, 512), (DONE, 513));
        assert_eq!(guest.read(DATA + 0x1000, SECTOR), expected);
    }
    // Three requests waited for 20 ms each, minus the minimum burst.
    assert!(started.elapsed() >= Duration::from_millis(55));
    let throttled = guest.device.activity().throttled;
    assert!(throttled >= Duration::from_millis(40), "{throttled:?}");

    // The device stops without waiting for these requests, and the next device processes them.
    drop(guest);
    let mut guest = image.start_limited(ImageAccess::ReadWrite, FEATURE_FLUSH, rate(1));
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    let started = Instant::now();
    guest.ask(0, &[(DATA, 16)], &[(DATA + 0xfff, 1)]);
    let queues = guest.stop();
    assert!(started.elapsed() < Duration::from_millis(900));
    assert_eq!(queues[0].queue.state().unwrap().position, 1);
    guest.resume(queues);
    assert_eq!(guest.answers(0, 1).len(), 1);
    assert!(started.elapsed() >= Duration::from_millis(900));

    // Waiting requests continue immediately after the removal of the limit.
    let started = Instant::now();
    guest.ask(0, &[(DATA, 16)], &[(DATA + 0xfff, 1)]);
    guest.device.limits().own().change(RateLimit::default());
    guest.device.apply_limits();
    assert_eq!(guest.answers(0, 1).len(), 1);
    assert!(started.elapsed() < Duration::from_millis(900));
}

#[test]
fn a_read_only_disk_is_not_written() {
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadOnly, FEATURE_FLUSH);
    assert_ne!(guest.device.features() & FEATURE_READ_ONLY, 0);
    assert_eq!(ask(&mut guest, WRITE, 0, 512, 0), (FAILED, 0));
    assert_eq!(ask(&mut guest, READ, 1, 0, 512), (DONE, 513));
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
}

#[test]
fn completed_requests_are_counted() {
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    ask(&mut guest, READ, 0, 0, 1024);
    ask(&mut guest, READ, 1, 0, 512);
    ask(&mut guest, WRITE, 0, 512, 0);
    ask(&mut guest, FLUSH, 0, 0, 0);
    // An invalid sector and an unsupported operation.
    assert_eq!(ask(&mut guest, READ, 1000, 0, 512).0, FAILED);
    ask(&mut guest, 99, 0, 0, 512);
    let traffic = |count, bytes| Traffic {
        count,
        size: ByteSize::from_bytes(bytes),
    };
    let expected = DiskActivity {
        read: traffic(2, 1536),
        written: traffic(1, 512),
        flushes: 1,
        failures: 0,
        invalid_requests: 1,
        throttled: Duration::ZERO,
    };
    assert_eq!(guest.device.activity(), expected);
}

#[test]
fn the_guest_reads_the_configuration_and_the_serial_number() {
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadOnly, FEATURE_FLUSH);
    let mut configuration = [0; 16];
    guest.device.read_configuration(0, &mut configuration);
    assert_eq!(configuration[..8], 256_u64.to_le_bytes());
    assert_eq!(configuration[12..], 254_u32.to_le_bytes());
    guest.write(DATA + 0x1000, &[0xff; 24]);
    assert_eq!(ask(&mut guest, READ_ID, 0, 0, 24), (DONE, 21));
    let expected = [&b"disk0"[..], &[0; 15], &[0xff; 4]].concat();
    assert_eq!(guest.read(DATA + 0x1000, 24), expected);
    assert_eq!(ask(&mut guest, READ_ID, 0, 0, 2), (DONE, 3));
}

#[test]
fn a_writable_disk_has_one_user() {
    let image = Image::new();
    let reader = image.open(ImageAccess::ReadOnly).unwrap();
    let other = image.open(ImageAccess::ReadOnly).unwrap();
    let refused = image.open(ImageAccess::ReadWrite).unwrap_err();
    assert!(
        matches!(refused, DiskError::Image(ImageError::InUse)),
        "{refused}"
    );
    drop((reader, other));
    let _writer = image.open(ImageAccess::ReadWrite).unwrap();
    let refused = image.open(ImageAccess::ReadOnly).unwrap_err();
    assert!(
        matches!(refused, DiskError::Image(ImageError::InUse)),
        "{refused}"
    );
    let refused = Disk::open(&env::temp_dir(), ImageAccess::ReadOnly, "").unwrap_err();
    assert!(matches!(refused, ImageError::WrongFileType), "{refused}");
}

#[test]
fn a_disk_that_is_released_shortly_afterwards_can_be_opened() {
    let image = Image::new();
    let former = image.open(ImageAccess::ReadWrite).unwrap();
    let leaving = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        drop(former);
    });
    image.open(ImageAccess::ReadWrite).unwrap();
    leaving.join().unwrap();
}

#[test]
fn a_disk_without_a_whole_sector_is_refused() {
    let image = Image::new();
    let file = File::options().write(true).open(&image.0).unwrap();
    file.set_len(511).unwrap();
    let refused = image.open(ImageAccess::ReadOnly).unwrap_err();
    assert!(
        matches!(refused, DiskError::Image(ImageError::Empty)),
        "{refused}"
    );
    file.set_len(512).unwrap();
    assert_eq!(image.open(ImageAccess::ReadOnly).unwrap().sector_count(), 1);
}

#[test]
fn a_disk_can_be_reopened_immediately_after_the_drop_of_its_device() {
    let image = Image::new();
    for _ in 0..50 {
        let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
        assert_eq!(ask(&mut guest, READ, 1, 0, 512), (DONE, 513));
        drop(guest);
    }
}

#[test]
fn a_chain_without_space_for_a_status_breaks_the_device() {
    let end = Guest::RAM.as_u64();
    let cases: [(&[AddressAndSize], &[AddressAndSize]); 3] = [
        (&[(DATA, 15)], &[(DATA, 513)]),
        (&[(DATA, 16)], &[]),
        (&[(DATA, 16)], &[(end - 256, 512), (DATA, 1)]),
    ];
    for (readable, writable) in cases {
        let image = Image::new();
        let mut guest = image.start(ImageAccess::ReadOnly, FEATURE_FLUSH);
        guest.ask(0, readable, writable);
        guest.wait_until_broken();
        assert_eq!(guest.stop().len(), 1);
    }
}

#[test]
fn a_broken_device_still_stops() {
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadOnly, FEATURE_FLUSH);
    guest.write(DATA, &[0; 16]);
    // The address of the status is outside RAM. The device detects this only after the data
    // transfer.
    for _ in 0..32 {
        let status = (Guest::RAM.as_u64(), 1);
        guest.ask(0, &[(DATA, 16)], &[(DATA + 0x1000, 0x1000), status]);
    }
    guest.wait_until_broken();
    assert!(guest.stop()[0].queue.state().is_none());
}

#[test]
fn a_disk_continues_after_a_stop() {
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadOnly, FEATURE_FLUSH);
    for sector in 0..3 {
        assert_eq!(ask(&mut guest, READ, sector, 0, 512), (DONE, 513));
        let queues = guest.stop();
        guest.resume(queues);
    }
    assert!(!guest.signal.is_broken());
}

#[test]
fn a_device_stops_when_no_request_is_in_flight() {
    let image = Image::new();
    for _ in 0..50 {
        let mut guest = image.start(ImageAccess::ReadOnly, FEATURE_FLUSH);
        guest.write(DATA, &[0; 16]);
        for _ in 0..64 {
            guest.ask(
                0,
                &[(DATA, 16)],
                &[(DATA + 0x1000, 0x1_0000), (DATA + 16, 1)],
            );
        }
        let queues = guest.stop();
        // The device has returned every chain that it took, whether or not the driver has seen it.
        let position = queues[0].queue.state().unwrap().position;
        let answered = guest.drivers[0].take_used().unwrap();
        assert_eq!(answered.len(), usize::from(position));
        assert!(answered.iter().all(|(_, written)| *written == 0x1_0001));
    }
}

/// An operation of a guest: its kind, the first sector and the number of sectors, the size of the
/// first buffer, and the first byte of the data. See [`execute_all`].
type Operation = (u8, usize, usize, usize, u8);

/// Returns arbitrary operations.
fn operations() -> impl Strategy<Value = Vec<Operation>> {
    let operation = (
        0..4_u8,
        0..SECTOR_COUNT - 8,
        1..8_usize,
        1..3000_usize,
        any::<u8>(),
    );
    prop::collection::vec(operation, 1..20)
}

/// Executes the operations on a disk with [`content`] and on an array, and compares the results.
/// Returns the array.
fn execute_all(guest: &mut Guest, operations: Vec<Operation>) -> Result<Vec<u8>, TestCaseError> {
    let mut expected = content();
    for (kind, sector, count, split, value) in operations {
        if kind == 2 {
            let first = u64::try_from(sector)?;
            let status = clearing::clear(guest, WRITE_ZEROES, first, count, clearing::UNMAP);
            prop_assert_eq!(status, DONE);
            expected[sector * SECTOR..(sector + count) * SECTOR].fill(0);
            continue;
        }
        if kind == 3 {
            prop_assert_eq!(ask(guest, FLUSH, 0, 0, 0), (DONE, 1));
            continue;
        }
        let is_write = kind == 1;
        let size = count * SECTOR;
        let split = split.min(size);
        // The boundaries of the buffers differ from those of the header, the data and the status.
        let header = [u32::from(is_write).to_le_bytes(), [0; 4]].concat();
        let sector_number = u64::try_from(sector)?.to_le_bytes();
        let before = [header, sector_number.to_vec()].concat();
        let bytes = (value..=u8::MAX).chain(0..=u8::MAX);
        let data: Vec<u8> = bytes.cycle().take(size).collect();
        let range = sector * SECTOR..(sector + count) * SECTOR;
        let far = DATA + 0x2_0000;
        let near_size = u64::try_from(split)?;
        let far_size = u64::try_from(size - split)?;
        if is_write {
            guest.write(DATA, &[&before[..], &data[..split]].concat());
            guest.write(far, &data[split..]);
            let readable = [(DATA, 16 + near_size), (far, far_size)];
            guest.ask(0, &readable, &[(DATA + 0x8000, 1)]);
            guest.answers(0, 1);
            expected[range].copy_from_slice(&data);
        } else {
            guest.write(DATA, &before);
            let near = DATA + 0x1_0000;
            let writable = [(near, near_size), (far, far_size + 1)];
            guest.ask(0, &[(DATA, 9), (DATA + 9, 7)], &writable);
            guest.answers(0, 1);
            let read = [guest.read(near, split), guest.read(far, size - split)].concat();
            prop_assert_eq!(&read, &expected[range]);
        }
    }
    prop_assert!(overlays::read_all(guest) == expected);
    Ok(expected)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Compares a disk with an array, for arbitrary divisions of the data into buffers, with and
    /// without an overlay, and with each method for requests to the kernel.
    #[test]
    fn a_disk_is_an_array_of_sectors(
        is_overlaid in any::<bool>(),
        method in prop::sample::select(METHODS),
        operations in operations(),
    ) {
        let image = Image::with_method(method);
        let mut guest = if is_overlaid {
            image.start_overlaid(FEATURE_FLUSH)
        } else {
            image.start(ImageAccess::ReadWrite, FEATURE_FLUSH)
        };
        let expected = execute_all(&mut guest, operations)?;
        drop(guest);
        let mut file = vec![0; expected.len()];
        File::open(&image.0)?.read_exact_at(&mut file, 0)?;
        let is_right = file == if is_overlaid { content() } else { expected };
        prop_assert!(is_right);
    }
}
