//! Tests of memory mapped from a chain of snapshots.

use std::fs::File;

use kiln_snapshot::PageSet;
use kiln_test_files::unlinked_file;
use kiln_units::GuestAddress;

use super::*;
use crate::saved_guest::{PAGES, file, memory, read};

/// Returns an incremental snapshot with these numbers, each at the start of a page. A zero is a
/// hole.
fn increment(pages: impl IntoIterator<Item = (u64, u64)>) -> (File, PageSet) {
    let size = memory().whole_file_size();
    let mut changed = PageSet::new(size / 4096);
    let file = unlinked_file(&[]);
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

/// The host pages of a Mac have 16 KiB, so one of them can contain data of both files.
#[test]
fn separate_changes_of_all_sizes_are_restored() {
    let pages = [0, 1, 2, 3, 5, 9, 12, 13, 14, 15, 16, 19, 20, 21, 22, 23, 24];
    let size = memory().whole_file_size() / 4096;
    // The last page of each region.
    let pages = pages.into_iter().chain([2305, size - 1]);
    let newer = increment(pages.clone().map(|page| (page, 100 + page)));
    let older = increment((0..size).map(|page| (page, 5000 + page)));
    let files = MemoryChain::new([newer, older], file());
    let memory = memory();
    assert_eq!(map_files(&memory, &files).unwrap(), Mapped::Whole);
    let changed: Vec<_> = pages.collect();
    for page in 0..size {
        let expected = if changed.contains(&page) { 100 } else { 5000 } + page;
        let range = memory.parts_of_whole_file(page * 4096..(page + 1) * 4096);
        let address = range.map(|range| range.start.as_u64()).next().unwrap();
        assert_eq!(read(&memory, address), expected, "page {page}");
    }
}

/// On a Mac, these files have no whole page to map, so they are read.
#[test]
#[cfg(target_os = "linux")]
fn files_that_alternate_too_often_are_not_mapped() {
    let memory = memory();
    let newer = increment((0..1200).map(|index| (index * 2, 1)));
    let files = MemoryChain::new([newer], file());
    assert_eq!(map_files(&memory, &files).unwrap(), Mapped::TooManyParts);
    assert_eq!(read(&memory, 0x1000), 0);
}

#[test]
fn a_truncated_file_is_found_until_the_memory_is_cleared() {
    for truncated in 0..2 {
        let memory = memory();
        let files = MemoryChain::new([increment([(4, 7)])], file());
        map_files(&memory, &files).unwrap();
        memory.check_file_sizes().unwrap();
        files.files().nth(truncated).unwrap().set_len(4096).unwrap();
        let Err(MemoryError::Lost { cause }) = memory.check_file_sizes() else {
            unreachable!("the loss is not reported");
        };
        assert!(matches!(*cause, MemoryError::FileLost));
        assert!(memory.check_content().is_err());
        memory.clear().unwrap();
        memory.declare_whole();
        assert!(!memory.has_files_to_check());
        memory.check_file_sizes().unwrap();
    }
}

#[test]
fn a_truncated_file_is_not_mapped() {
    let memory = memory();
    let files = MemoryChain::new([increment([(4, 7)])], file());
    for file in files.files() {
        file.set_len(memory.whole_file_size() - 1).unwrap();
        let error = map_files(&memory, &files).unwrap_err();
        assert!(matches!(error, MemoryError::FileTooSmall { .. }), "{error}");
        file.set_len(memory.whole_file_size()).unwrap();
    }
}
