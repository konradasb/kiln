//! Tests of reads whose data alternates between an overlay and its base.

use std::io::IoSliceMut;
use std::ops::Range;
use std::os::fd::AsFd;

use kiln_overlay::{Layers, Overlay, Place, WhenNew};
use rustix::fs::{Advice, fadvise};
use rustix::io::{Errno, ReadWriteFlags, preadv2};

use super::*;
use crate::disk_file::DiskFile;
use crate::request::ranges_of;
use crate::system::is_in_memory;

/// The size of a page, and of a part of the reads.
const PART: usize = 4096;

/// The number of parts of a read.
const PART_COUNT: usize = 160;

/// Returns whether a part of a file is in the page cache. If not, this call can begin to read it.
fn is_cached(file: &File, part: usize) -> bool {
    let position = u64::try_from(part * PART).unwrap();
    let mut content = [0; PART];
    let mut buffers = [IoSliceMut::new(&mut content)];
    match preadv2(file, &mut buffers, position, ReadWriteFlags::NOWAIT) {
        Ok(count) => count == PART,
        Err(error) => {
            assert_eq!(error, Errno::AGAIN);
            false
        }
    }
}

/// Writes the content of a file to the storage and removes it from the page cache.
fn evict(file: &File) {
    kiln_file_sync::sync_all(file).unwrap();
    fadvise(file, 0, None, Advice::DontNeed).unwrap();
}

#[test]
fn a_range_extends_from_the_first_to_the_last_part_in_a_file() {
    let image = Image::new();
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(image.overlay())
        .unwrap();
    let count = 64;
    let layers = Layers::none(count);
    let mut overlay = Overlay::open(&file, count, layers, WhenNew::Create).unwrap();
    overlay.insert(8..16);
    overlay.insert(24..32);
    let start = overlay.data_position(Place::Overlay, 0).unwrap();
    let base = |sectors: Range<u64>| (DiskFile::Base, sectors.start * 512..sectors.end * 512);
    let in_overlay = |sectors: Range<u64>| {
        let positions = start + sectors.start * 512..start + sectors.end * 512;
        (DiskFile::Overlay, positions)
    };
    assert_eq!(ranges_of(&overlay, 0..8), [base(0..8)]);
    assert_eq!(ranges_of(&overlay, 4..20), [base(4..20), in_overlay(8..16)]);
    assert_eq!(
        ranges_of(&overlay, 10..40),
        [in_overlay(10..32), base(16..40)]
    );
    assert_eq!(ranges_of(&overlay, 5..5), []);
}

#[test]
fn a_read_that_waits_announces_its_later_parts() {
    // The page cache of a tmpfs is its storage.
    let image = Image::in_directory(Path::new("/var/tmp"));
    if is_in_memory(File::open(&image.0).unwrap().as_fd()) {
        eprintln!("skipped, because /var/tmp is a tmpfs");
        return;
    }
    let content: Vec<u8> = (0..PART_COUNT)
        .flat_map(|part| vec![u8::try_from(part).unwrap(); PART])
        .collect();
    fs::write(&image.0, &content).unwrap();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);

    // The base has the first, the third and the last part.
    let mut expected = content;
    let written = [1..2, 3..PART_COUNT - 1];
    for parts in written {
        let bytes = parts.start * PART..parts.end * PART;
        expected[bytes.clone()].fill(0xaa);
        guest.write(DATA + 0x1000, &expected[bytes.clone()]);
        let sector = u64::try_from(bytes.start / SECTOR).unwrap();
        let size = u64::try_from(bytes.len()).unwrap();
        assert_eq!(ask(&mut guest, WRITE, sector, size, 0), (DONE, 1));
    }
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));

    let files = [&image.0, &image.overlay()].map(|path| File::open(path).unwrap());
    // The guest never reads this part from the base, and it is far from those that the guest reads.
    let unread = PART_COUNT / 2;
    files.iter().for_each(evict);
    assert!(!is_cached(&files[0], unread));
    let size = u64::try_from(expected.len()).unwrap();
    let deadline = Instant::now() + DEADLINE;
    // A fast storage can deliver the first part at once, and then nothing is announced.
    loop {
        files.iter().for_each(evict);
        assert_eq!(ask(&mut guest, READ, 0, 0, size).0, DONE);
        assert!(guest.read(DATA + 0x1000, expected.len()) == expected);
        thread::sleep(Duration::from_millis(5));
        if is_cached(&files[0], unread) {
            break;
        }
        assert!(Instant::now() < deadline, "no part was announced");
    }

    // The announcements neither delay nor replace the results of later requests.
    for _ in 0..50 {
        files.iter().for_each(evict);
        assert_eq!(ask(&mut guest, READ, 0, 0, size).0, DONE);
    }
    assert!(guest.read(DATA + 0x1000, expected.len()) == expected);
}
