//! Tests of memory mapped from a chain of snapshots.

use std::fs::File;

use kiln_snapshot::PageSet;
use kiln_units::GuestAddress;
use rustix::fs::{MemfdFlags, memfd_create};

use super::*;
use crate::saved_guest::{PAGES, file, memory, read};

/// Returns an incremental snapshot with these numbers, each at the start of a page. A zero is a
/// hole.
fn increment(pages: impl IntoIterator<Item = (u64, u64)>) -> (File, PageSet) {
    let size = memory().whole_file_size();
    let mut changed = PageSet::new(size / 4096);
    let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
    file.set_len(size).unwrap();
    for (page, value) in pages {
        changed.insert(page);
        if value > 0 {
            rustix::io::pwrite(&file, &value.to_ne_bytes(), page * 4096).unwrap();
        }
    }
    (file, changed)
}

#[test]
fn each_page_is_mapped_from_the_newest_file() {
    let memory = memory();
    let newer = increment([(3, 0), (4, 7), (1024 + 512, 8)]);
    let files = MemoryChain::new([newer], file());
    assert_eq!(map_files(&memory, &files).unwrap(), Mapped::Whole);
    drop(files);
    let expected = PAGES.into_iter().filter(|(address, _)| *address != 0x3000);
    let changed = [
        (0x3000, 0),
        (0x4000, 7),
        (6 << 20, 8),
        ((6 << 20) + 0x1000, 0),
    ];
    for (address, value) in expected.chain(changed) {
        assert_eq!(read(&memory, address), value, "{address:#x}");
    }
    memory.write(GuestAddress::new(0x4000), &9_u64).unwrap();
    assert_eq!(read(&memory, 0x4000), 9);
    memory.check_content().unwrap();
}

#[test]
fn files_that_alternate_too_often_are_not_mapped() {
    let memory = memory();
    let newer = increment((0..1200).map(|index| (index * 2, 1)));
    let files = MemoryChain::new([newer], file());
    assert_eq!(map_files(&memory, &files).unwrap(), Mapped::TooManyParts);
    assert_eq!(read(&memory, 0x1000), 0);
}
