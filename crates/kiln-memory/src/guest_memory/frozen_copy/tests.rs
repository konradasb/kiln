use std::fs::File;

use kiln_test_files::unlinked_file;
use kiln_units::{ByteSize, GuestAddress};

use super::*;
use crate::{Backing, PluggableRange, RamRange};

/// The page size of the host.
const PAGE: u64 = 16384;

/// The number of pages of the memory.
const PAGES: u64 = 64;

const LAYOUT: [RamRange; 1] = [RamRange {
    start: GuestAddress::new(1 << 32),
    size: ByteSize::from_bytes(PAGES * PAGE),
}];

fn memory() -> GuestMemory {
    GuestMemory::new(&LAYOUT, Backing::Private).unwrap()
}

/// Returns the address of a page.
fn page(index: u64) -> GuestAddress {
    GuestAddress::new((1 << 32) + index * PAGE)
}

fn read(memory: &GuestMemory, index: u64) -> u64 {
    memory.read(page(index)).unwrap()
}

/// Returns a file in which each of these pages starts with its number, and which has holes
/// otherwise.
fn file(pages: &[u64]) -> File {
    let memory = memory();
    for index in pages {
        memory.write(page(*index), index).unwrap();
    }
    let file = unlinked_file(&[]);
    let written = memory.write_to_file(&file, |_| true).unwrap();
    assert!(written.is_continue());
    file
}

/// Returns the numbers of the used pages.
fn used(memory: &GuestMemory) -> Vec<u64> {
    let parts = memory.parts_with_content().into_iter();
    parts
        .flat_map(|part| part.start / PAGE..part.end / PAGE)
        .collect()
}

#[test]
fn a_copy_does_not_change() {
    let memory = memory();
    memory.write(page(1), &1_u64).unwrap();
    let copy = memory.frozen_copy().unwrap().unwrap();
    memory.write(page(1), &2_u64).unwrap();
    memory.write(page(2), &2_u64).unwrap();
    assert_eq!((read(&copy, 1), read(&copy, 2)), (1, 0));
    copy.write(page(3), &3_u64).unwrap();
    assert_eq!(read(&memory, 3), 0);
    drop(copy);
    assert_eq!((read(&memory, 1), read(&memory, 2)), (2, 2));
}

#[test]
fn a_copy_of_mapped_files_does_not_change() {
    let file = file(&[4, 5, 40]);
    let memory = memory();
    memory.map_whole_files([(&file, 0..32 * PAGE)]).unwrap();
    memory.write(page(5), &6_u64).unwrap();
    let copy = memory.frozen_copy().unwrap().unwrap();
    memory.write(page(4), &7_u64).unwrap();
    memory.write(page(5), &7_u64).unwrap();
    assert_eq!([4, 5, 40].map(|index| read(&copy, index)), [4, 6, 0]);
    copy.check_content().unwrap();
}

#[test]
fn only_used_pages_have_content() {
    let memory = memory();
    assert_eq!(used(&memory), []);
    for index in [1, 2, 60] {
        memory.write(page(index), &index).unwrap();
    }
    assert_eq!(used(&memory), [1, 2, 60]);
    let copy = memory.frozen_copy().unwrap().unwrap();
    memory.write(page(9), &9_u64).unwrap();
    assert_eq!(used(&copy), [1, 2, 60]);
    assert_eq!(used(&memory), [1, 2, 9, 60]);
}

#[test]
fn unread_pages_of_a_file_have_content() {
    let file = file(&[4, 5]);
    let memory = memory();
    memory
        .map_whole_files([(&file, 4 * PAGE..6 * PAGE)])
        .unwrap();
    memory.write(page(5), &6_u64).unwrap();
    memory.write(page(8), &8_u64).unwrap();
    for memory in [memory.frozen_copy().unwrap().unwrap(), memory] {
        assert_eq!(used(&memory), [4, 5, 8]);
        let saved = unlinked_file(&[]);
        let _ = memory.write_to_file(&saved, |_| true).unwrap();
        let restored = self::memory();
        let all = 0..restored.whole_file_size();
        restored.read_data_of_whole_files([(&saved, all)]).unwrap();
        assert_eq!([4, 5, 8].map(|index| read(&restored, index)), [4, 6, 8]);
    }
}

/// The read would never end, and its process could not be killed.
#[test]
fn a_file_is_not_read_to_its_own_mapping() {
    let file = file(&[4, 5]);
    let memory = memory();
    memory
        .map_whole_files([(&file, 4 * PAGE..6 * PAGE)])
        .unwrap();
    for _ in 0..2 {
        let parts = [(&file, 0..memory.whole_file_size())];
        let error = memory.read_data_of_whole_files(parts).unwrap_err();
        assert!(matches!(error, MemoryError::File { .. }), "{error}");
        // The host cannot replace the mapping, because the guest would not notice it.
        memory.clear().unwrap();
        memory.declare_whole();
    }
}

#[test]
fn memory_can_be_cleared_while_a_copy_exists() {
    let memory = memory();
    memory.write(page(1), &1_u64).unwrap();
    let copy = memory.frozen_copy().unwrap().unwrap();
    memory.clear().unwrap();
    assert_eq!((read(&memory, 1), read(&copy, 1)), (0, 1));
}

#[test]
fn cleared_memory_has_no_content_of_a_file() {
    let file = file(&[4, 5]);
    let memory = memory();
    memory
        .map_whole_files([(&file, 0..memory.whole_file_size())])
        .unwrap();
    memory.write(page(5), &6_u64).unwrap();
    memory.clear().unwrap();
    memory.declare_whole();
    assert_eq!([4, 5].map(|index| read(&memory, index)), [0, 0]);
}

#[test]
fn a_copy_has_the_plugged_blocks_of_its_time() {
    const BLOCK: u64 = 2 << 20;
    let blocks = |first: u64, count: u64| RamRange {
        start: GuestAddress::new((2 << 32) + first * BLOCK),
        size: ByteSize::from_bytes(count * BLOCK),
    };
    let pluggable = PluggableRange {
        range: blocks(0, 4),
        block_size: ByteSize::from_bytes(BLOCK),
    };
    let memory = GuestMemory::with_pluggable(&LAYOUT, Some(pluggable), Backing::Private).unwrap();
    memory.plug(blocks(1, 1)).unwrap();
    let copy = memory.frozen_copy().unwrap().unwrap();
    memory.plug(blocks(2, 1)).unwrap();
    let usable: Vec<_> = copy.usable_ranges().collect();
    assert_eq!(usable, [LAYOUT[0], blocks(1, 1)]);
}

#[test]
fn memory_in_a_file_has_no_copy() {
    let memory = GuestMemory::new(&LAYOUT, Backing::Memfd).unwrap();
    assert!(memory.frozen_copy().unwrap().is_none());
}

#[test]
fn lost_content_is_not_copied() {
    let memory = memory();
    memory.declare_lost(Arc::new(MemoryError::FileLost));
    memory.frozen_copy().unwrap_err();
}
