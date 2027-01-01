//! The block device.

mod model;

use std::fs;
use std::path::Path;
use std::sync::Arc;

use arbitrary::{Arbitrary, Unstructured};
use kiln_block::{Block, Disk, IoMethod, RingSupply, WhenNew};
use kiln_event_loop::Worker;
use kiln_image::{Image, ImageAccess, PageCache};
use kiln_rate_limit::RateLimits;
use kiln_test_files::TestDirectory;
use kiln_units::ByteSize;

use self::model::Model;
use crate::device_session::{self, Request, any_request};
use crate::reached::reached;

/// The number of complete sectors of the disk image.
const SECTOR_COUNT: u64 = 64;

/// The size of these sectors.
const SECTORS_SIZE: usize = 64 * 512;

/// The size of the incomplete last sector of an image in the page cache.
const EXCESS: usize = 100;

/// The number of sectors by which an overlay is larger than the image.
const ADDED_SECTORS: u64 = 16;

/// The value of every byte in the image.
const CONTENT: u8 = 0xd5;

/// A valid or almost valid request to a disk.
#[derive(Arbitrary, Debug)]
enum DiskRequest {
    /// A read.
    Read(Sectors),
    /// A write.
    Write(Sectors),
    /// A discard or write-zeroes request.
    Clear {
        /// The sectors.
        sectors: Sectors,
        /// Whether the request is a write-zeroes request.
        has_zeros: bool,
        /// The flags. The only valid flag is 1.
        flags: u8,
    },
    /// Any other request.
    Other {
        /// The request type.
        kind: u8,
        /// The size of the device-writable buffer.
        room: u8,
    },
}

/// A range of sectors. It can exceed the disk.
#[derive(Debug)]
struct Sectors {
    /// The position of the range.
    place: Place,
    /// The number of sectors.
    count: u8,
    /// The number of excess bytes, which makes the length invalid unless zero.
    extra: Option<u8>,
}

impl Arbitrary<'_> for Sectors {
    /// Chooses a valid range in most cases. Otherwise, the device refuses almost all requests.
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        Ok(Self {
            place: match input.int_in_range(0..=15)? {
                0..=13 => Place::Within(input.arbitrary()?),
                14 => Place::PastEnd(input.arbitrary()?),
                _ => Place::BeforeOverflow(input.arbitrary()?),
            },
            count: input.arbitrary()?,
            extra: if input.ratio(1, 16)? {
                Some(input.arbitrary()?)
            } else {
                None
            },
        })
    }
}

/// The position of a range of sectors.
#[derive(Debug)]
enum Place {
    /// The range is within the disk. It ends at the end of the disk if there is no room for it at
    /// this sector.
    Within(u8),
    /// The range ends this many sectors after the end of the disk.
    PastEnd(u8),
    /// The range begins this many sectors before the maximum sector number.
    BeforeOverflow(u8),
}

impl Sectors {
    /// Returns the first sector and the length in bytes.
    fn range(&self) -> (u64, u32) {
        let count = self.count % 80;
        let first = match self.place {
            Place::Within(first) => {
                let last_start = SECTOR_COUNT.saturating_sub(count.into());
                u64::from(first).min(last_start)
            }
            Place::PastEnd(distance) => {
                let end = SECTOR_COUNT + u64::from(distance % 32);
                end.saturating_sub(count.into())
            }
            Place::BeforeOverflow(distance) => u64::MAX - u64::from(distance),
        };
        let size = u32::from(count) * 512 + self.extra.map_or(0, u32::from);
        (first, size)
    }
}

/// Creates a request to a disk.
fn disk_request(bytes: &mut Unstructured<'_>) -> arbitrary::Result<Request> {
    if bytes.ratio(1, 8)? {
        return any_request(bytes);
    }
    let (kind, sector, data_size, room) = match DiskRequest::arbitrary(bytes)? {
        DiskRequest::Read(sectors) => {
            let (first, size) = sectors.range();
            (0, first, 0, size + 1)
        }
        DiskRequest::Write(sectors) => {
            let (first, size) = sectors.range();
            (1, first, size, 1)
        }
        DiskRequest::Clear {
            sectors,
            has_zeros,
            flags,
        } => {
            let (first, size) = sectors.range();
            let kind: u32 = if has_zeros { 13 } else { 11 };
            let mut content = [kind.to_le_bytes(), [0; 4], [0; 4], [0; 4]].concat();
            content.extend(first.to_le_bytes());
            // The number of excess bytes makes the sector count exceed the maximum.
            let count = (size / 512) | ((size % 512) << 18);
            content.extend(count.to_le_bytes());
            content.extend(u32::from(flags % 3).to_le_bytes());
            return Ok(Request { content, room: 1 });
        }
        DiskRequest::Other { kind, room } => (kind, 0, 0, room.into()),
    };
    let mut content = Vec::new();
    content.extend(u32::from(kind).to_le_bytes());
    content.extend([0; 4]);
    content.extend(sector.to_le_bytes());
    content.resize(content.len() + usize::try_from(data_size).unwrap(), 0x11);
    Ok(Request { content, room })
}

/// The writable file of a disk.
#[derive(Arbitrary, Clone, Copy, Debug, Eq, PartialEq)]
enum Writable {
    /// None: the disk is read-only.
    Nothing,
    /// The image.
    Disk,
    /// The overlay.
    Overlay,
}

/// Runs arbitrary driver actions on a disk. A read-only image or an image under an overlay never
/// changes. The size of an image and the bytes after its last complete sector never change either.
/// The overlay remains valid. If the driver sends only valid requests, the disk has the content
/// that the driver has written, also after a restart.
pub fn block(data: &[u8]) {
    run(data, &TestDirectory::new("fuzz"), PageCache::Used);
}

/// Does the same with a disk that bypasses the page cache of the host. The file system of
/// `/var/tmp` must support direct I/O. It is not a tmpfs on common distributions.
pub fn direct_block(data: &[u8]) {
    let directory = TestDirectory::new_in(Path::new("/var/tmp"), "fuzz");
    run(data, &directory, PageCache::Bypassed);
}

impl Model {
    /// Returns the initial content of the disk.
    fn of(writable: Writable) -> Self {
        let mut sectors = vec![Some(vec![CONTENT; 512]); SECTORS_SIZE / 512];
        if writable == Writable::Overlay {
            // The image can have a part of the first added sector.
            sectors.push(None);
            let all = usize::try_from(SECTOR_COUNT + ADDED_SECTORS).unwrap();
            sectors.resize(all, Some(vec![0; 512]));
        }
        Self {
            sectors,
            is_writable: writable != Writable::Nothing,
        }
    }
}

/// Runs arbitrary driver actions on a disk with files in this directory.
fn run(data: &[u8], directory: &TestDirectory, page_cache: PageCache) {
    let input = &mut Unstructured::new(data);
    let Ok(writable) = Writable::arbitrary(input) else {
        return;
    };
    let Ok((has_several_queues, method)) = <(bool, u8)>::arbitrary(input) else {
        return;
    };
    // One byte selects the I/O method and the driver.
    let is_valid_driver = method >= 128;
    let method = match method % 3 {
        0 => IoMethod::IoUring,
        1 => IoMethod::SynchronousWrites,
        _ => IoMethod::Synchronous,
    };
    let image = directory.join("disk");
    // An image that the guest writes to with direct I/O must consist of whole blocks.
    let excess = match page_cache {
        PageCache::Used => EXCESS,
        PageCache::Bypassed => 0,
    };
    let size = SECTORS_SIZE + excess;
    fs::write(&image, vec![CONTENT; size]).unwrap();
    let access = match writable {
        Writable::Disk => ImageAccess::ReadWrite,
        Writable::Nothing | Writable::Overlay => ImageAccess::ReadOnly,
    };
    let overlay = directory.join("overlay");
    // The disk is larger than its image.
    let overlaid_size = ByteSize::from_bytes((SECTOR_COUNT + ADDED_SECTORS) * 512);
    let open = |when_new| {
        let image = Image::open_with(&image, access, page_cache).unwrap();
        let disk = Disk::from_image(image, "fuzz").unwrap();
        match writable {
            Writable::Overlay => {
                let disk = disk.with_min_size(overlaid_size).unwrap();
                disk.with_overlay(&overlay, &[], when_new).unwrap()
            }
            Writable::Nothing | Writable::Disk => disk,
        }
    };
    let disk = open(WhenNew::Create);
    let worker = Arc::new(Worker::stepped().unwrap());
    // One worker serves all queues, so that the order of their operations is reproducible.
    let queues = vec![Arc::clone(&worker); if has_several_queues { 3 } else { 1 }];
    let rings = Arc::new(RingSupply::until_confinement());
    let start = |disk| {
        let rings = Arc::clone(&rings);
        Block::new(queues.clone(), disk, method, rings, RateLimits::default()).unwrap()
    };
    if is_valid_driver {
        let mut model = Model::of(writable);
        model::run(start(disk), &worker, &mut model, input);
        // The next process must find the same content.
        model::check(start(open(WhenNew::Refuse)), &worker, &mut model);
    } else {
        device_session::run(start(disk), &worker, &mut (), disk_request, input);
    }

    let content = fs::read(&image).unwrap();
    assert_eq!(content.len(), size);
    if !is_valid_driver && content[..SECTORS_SIZE].iter().any(|byte| *byte != CONTENT) {
        reached("a change by any driver");
    }
    let changed = match writable {
        Writable::Disk => SECTORS_SIZE,
        Writable::Nothing | Writable::Overlay => 0,
    };
    let unchanged = &content[changed..];
    assert!(unchanged.iter().all(|byte| *byte == CONTENT));
    open(WhenNew::Refuse);
}
