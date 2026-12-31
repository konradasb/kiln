//! Tests of the memory as a file.

use std::iter;
use std::ops::ControlFlow;
use std::os::unix::fs::{FileExt, MetadataExt};

use kiln_units::GuestAddress;
use proptest::prelude::*;
use rustix::fs::{MemfdFlags, memfd_create};

use super::*;
use crate::{Backing, RamRange};

/// Two regions. The first is larger than one piece, and its size is not a multiple of a piece.
const LAYOUT: [RamRange; 2] = [
    RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_kib(1032),
    },
    RamRange {
        start: GuestAddress::new(1 << 32),
        size: ByteSize::from_kib(16),
    },
];

/// The total number of pages.
const PAGES: u64 = (1032 + 16) / 4;

fn memory() -> GuestMemory {
    let memory = GuestMemory::new(&LAYOUT, Backing::Private).unwrap();
    memory.open_page_table();
    memory
}

fn file() -> File {
    File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap())
}

/// Returns the address of a page of the file.
fn address(page: u64) -> GuestAddress {
    let position = page * 4096;
    let low = LAYOUT[0].size.as_u64();
    GuestAddress::new(
        position
            .checked_sub(low)
            .map_or(position, |high| high + (1 << 32)),
    )
}

fn copy(memory: &GuestMemory) -> (GuestMemory, File) {
    let file = file();
    let outcome = memory.write_to_file(&file, |_| true).unwrap();
    assert_eq!(outcome, ControlFlow::Continue(()));
    assert_eq!(file.metadata().unwrap().len(), PAGES * 4096);
    let copy = self::memory();
    copy.read_data_of_whole_files([(&file, 0..copy.whole_file_size())])
        .unwrap();
    (copy, file)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn what_is_written_is_read(
        pages in prop::collection::btree_map(0..PAGES, (0..512_u64, 1..=u64::MAX), 0..40),
    ) {
        let memory = memory();
        for (page, (word, value)) in &pages {
            memory.write(address(*page).checked_add(ByteSize::from_bytes(word * 8)).unwrap(), value)?;
        }
        let (copy, file) = copy(&memory);
        for page in 0..PAGES {
            let expected = memory.read::<[u64; 512]>(address(page))?;
            let found = copy.read::<[u64; 512]>(address(page))?;
            prop_assert_eq!(expected, found);
        }
        // Everything else is a hole. The file is on a tmpfs, which has no larger blocks.
        let blocks = file.metadata()?.blocks();
        prop_assert_eq!(blocks, u64::try_from(pages.len())? * 8);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn pieces_have_all_that_is_not_zero(
        pages in prop::collection::btree_set(0..PAGES, 0..12),
        piece_pages in 1..300_u64,
    ) {
        let memory = memory();
        for page in &pages {
            memory.write(address(*page), &1_u64)?;
        }
        let (_, file) = copy(&memory);
        let pieces = memory.pieces_with_data(&file, ByteSize::from_bytes(piece_pages * 4096))?;
        prop_assert!(pieces.is_sorted_by_key(|piece| piece.start));
        let has = |piece: &RamRange, page: &u64| piece.contains(address(*page));
        // The pieces are minimal and distinct.
        prop_assert!(pieces.iter().all(|piece| pages.iter().any(|page| has(piece, page))));
        let count = |page: &u64| pieces.iter().filter(|piece| has(piece, page)).count();
        prop_assert!(pages.iter().all(|page| count(page) == 1));
        // Together, the pieces contain all data.
        let restored = self::memory();
        for piece in pieces {
            restored.read_part_of_whole_file(&file, piece)?;
        }
        for page in 0..PAGES {
            let expected = u64::from(pages.contains(&page));
            prop_assert_eq!(restored.read::<u64>(address(page))?, expected);
        }
    }
}

#[test]
fn a_piece_does_not_contain_data_of_the_next_region() {
    let memory = memory();
    let first = memory.regions().next().unwrap().0;
    let next = memory.regions().nth(1).unwrap().0;
    memory.write(next.start, &1_u64).unwrap();
    let (_, file) = copy(&memory);
    // The last piece of the first region would extend into the second.
    let size = first.size.as_u64() / 4096 + 1;
    let pieces = memory.pieces_with_data(&file, ByteSize::from_bytes(size * 4096));
    assert_eq!(
        pieces.unwrap(),
        [next].map(|range| RamRange {
            start: range.start,
            size: range.size.min(ByteSize::from_bytes(size * 4096)),
        })
    );
}

#[test]
fn a_read_beyond_the_end_of_the_file_fails() {
    let file = file();
    file.set_len(4096).unwrap();
    let part = |start, pages: u64| RamRange {
        start: GuestAddress::new(start),
        size: ByteSize::from_bytes(pages * 4096),
    };
    memory().read_part_of_whole_file(&file, part(0, 1)).unwrap();
    for part in [part(0, 2), part(1 << 32, 1), part(1 << 31, 1)] {
        assert!(memory().read_part_of_whole_file(&file, part).is_err());
    }
}

#[test]
fn a_write_can_be_cancelled() {
    let memory = memory();
    for page in [0, PAGES - 1] {
        memory.write(address(page), &1_u8).unwrap();
    }
    let mut left = 1;
    let outcome = memory.write_to_file(&file(), |size| {
        assert!(size > 0);
        left -= 1;
        left >= 0
    });
    assert_eq!(outcome.unwrap(), ControlFlow::Break(()));
    assert_eq!(left, -1);
}

#[test]
fn a_write_error_is_reported() {
    let memory = memory();
    memory.write(GuestAddress::new(8), &1_u64).unwrap();
    let read_only = File::open("/dev/null").unwrap();
    assert!(memory.write_to_file(&read_only, |_| true).is_err());
}

#[test]
fn a_short_file_leaves_zeros() {
    let file = file();
    file.set_len(4096).unwrap();
    let read = memory().read_data_of_whole_files([(&file, 0..PAGES * 4096)]);
    read.unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn parts_are_written_and_read_by_themselves(
        written in prop::collection::btree_set(0..PAGES, 0..40),
        read in 0..PAGES,
        count in 0..PAGES,
    ) {
        let memory = memory();
        for page in 0..PAGES {
            memory.write(address(page), &(page + 1))?;
        }
        let file = file();
        let parts = written.iter().map(|page| page * 4096..(page + 1) * 4096);
        let outcome = memory.write_parts_to_file(&file, parts, |_| true)?;
        prop_assert_eq!(outcome, ControlFlow::Continue(()));
        let metadata = file.metadata()?;
        prop_assert_eq!(metadata.len(), PAGES * 4096);
        prop_assert_eq!(metadata.blocks(), u64::try_from(written.len())? * 8);

        let copy = self::memory();
        copy.track_written_pages();
        copy.read_data_of_whole_files([(&file, read * 4096..(read + count) * 4096)])?;
        for page in 0..PAGES {
            let is_there = written.contains(&page) && (read..read + count).contains(&page);
            let expected = if is_there { page + 1 } else { 0 };
            prop_assert_eq!(copy.read::<u64>(address(page))?, expected);
        }
        let marked = copy.take_written_pages().into_iter();
        let marked: u32 = marked.flat_map(|range| range.pages).map(u64::count_ones).sum();
        let expected = written.range(read..read + count).count();
        prop_assert_eq!(usize::try_from(marked)?, expected);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn each_part_is_read_from_its_file(
        // For each page, the number of its file, and whether each file has data there.
        pages in prop::collection::vec(
            (0..3_usize, any::<[bool; 3]>()), usize::try_from(PAGES).unwrap()),
    ) {
        let files = [(); 3].map(|()| file());
        for (number, file) in (1_u8..).zip(&files) {
            file.set_len(PAGES * 4096)?;
            for (page, (_, has_data)) in (0..).zip(&pages) {
                if has_data[usize::from(number) - 1] {
                    file.write_all_at(&[number; 4096], page * 4096)?;
                }
            }
        }
        let mut parts: Vec<(usize, Range<u64>)> = Vec::new();
        for (page, (number, _)) in (0..).zip(&pages) {
            let positions = page * 4096..(page + 1) * 4096;
            match parts.last_mut().filter(|(last, _)| last == number) {
                Some((_, last)) => last.end = positions.end,
                None => parts.push((*number, positions)),
            }
        }
        let memory = memory();
        memory.read_data_of_whole_files(
            parts.into_iter().map(|(number, positions)| (&files[number], positions)),
        )?;
        for (page, (number, has_data)) in (0..).zip(&pages) {
            let expected = if has_data[*number] { u8::try_from(number + 1)? } else { 0 };
            prop_assert_eq!(memory.read::<[u8; 4096]>(address(page))?, [expected; 4096]);
        }
    }
}

proptest! {
    #[test]
    fn positions_and_addresses_go_together(start in 0..PAGES + 2, count in 0..PAGES) {
        let memory = memory();
        let positions = start * 4096..(start + count) * 4096;
        let parts: Vec<_> = memory.parts_of_whole_file(positions.clone()).collect();
        prop_assert!(parts.len() <= 2);
        let mut position = positions.start;
        for part in &parts {
            prop_assert_eq!(memory.position_in_whole_file(part.start), Some(position));
            position += part.size.as_u64();
        }
        let end = positions.end.min(PAGES * 4096);
        prop_assert_eq!(position, end.max(positions.start));
    }
}

#[test]
fn only_used_pages_are_read() {
    let memory = memory();
    assert_eq!(memory.used_positions(), Some(Vec::new()));
    // A read of an untouched page does not make the page used.
    assert_eq!(memory.read::<u64>(address(7)).unwrap(), 0);
    assert_eq!(memory.used_positions(), Some(Vec::new()));
    for (page, value) in [(3, 1_u64), (4, 0), (PAGES - 5, 1), (PAGES - 1, 1)] {
        memory.write(address(page), &value).unwrap();
    }
    let used = [3..5, PAGES - 5..PAGES - 4, PAGES - 1..PAGES];
    let used = used.map(|pages| pages.start * 4096..pages.end * 4096);
    assert_eq!(memory.used_positions().unwrap(), used);
}

#[test]
fn cleared_memory_is_not_allocated() {
    let memory = memory();
    for page in [3, 258] {
        memory.write(address(page), &7_u64).unwrap();
    }
    // The range begins and ends within a page.
    let (start, end) = (3 * 4096 + 1, PAGES * 4096 - 1);
    memory.clear_part_of_whole_file(start, end - start).unwrap();
    let used = [3..4, 258..259].map(|pages| pages.start * 4096..pages.end * 4096);
    assert_eq!(memory.used_positions().unwrap(), used);
    assert_eq!(memory.read::<u64>(address(3)).unwrap(), 7);
    assert_eq!(memory.read::<u64>(address(258)).unwrap(), 0);
    memory.clear_part_of_whole_file(0, PAGES * 4096).unwrap();
    assert_eq!(memory.read::<u64>(address(3)).unwrap(), 0);
    for (position, bytes) in [(0, PAGES * 4096 + 1), (PAGES * 4096, 1), (u64::MAX, 1)] {
        memory
            .clear_part_of_whole_file(position, bytes)
            .unwrap_err();
    }
}

#[test]
fn many_used_ranges_are_found() {
    let layout = [RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_kib(4 * 1500),
    }];
    // A huge page would be used as a whole.
    for backing in [Backing::SmallPages, Backing::MemfdOfSmallPages] {
        let memory = GuestMemory::new(&layout, backing).unwrap();
        memory.open_page_table();
        let pages = (0..1500).step_by(2);
        for page in pages.clone() {
            memory.write(GuestAddress::new(page * 4096), &1_u8).unwrap();
        }
        let used: Vec<_> = pages.map(|page| page * 4096..(page + 1) * 4096).collect();
        assert_eq!(memory.used_positions().unwrap(), used);
    }
}

#[test]
fn pages_written_by_another_process_are_used() {
    let memory = GuestMemory::new(&LAYOUT, Backing::MemfdOfSmallPages).unwrap();
    let file = memory.file().unwrap().try_clone().unwrap();
    let other = GuestMemory::new(&LAYOUT, Backing::File(file)).unwrap();
    other.write(address(9), &5_u64).unwrap();
    let page = 9 * 4096..10 * 4096;
    assert_eq!(memory.used_positions().unwrap(), [page]);
    let (copy, _) = copy(&memory);
    assert_eq!(copy.read::<u64>(address(9)).unwrap(), 5);
}

#[test]
fn withheld_memory_is_read() {
    let memory = memory();
    memory.declare_withheld();
    assert_eq!(memory.used_positions(), None);
    memory.declare_whole();
    assert_eq!(memory.used_positions(), Some(Vec::new()));
}

#[test]
fn without_a_page_table_and_with_swap_space_all_memory_is_read() {
    let memory = GuestMemory::new(&LAYOUT, Backing::SmallPages).unwrap();
    memory.write(address(9), &5_u64).unwrap();
    memory.write(address(PAGES - 1), &6_u64).unwrap();
    let used = [9..10, PAGES - 1..PAGES].map(|pages| pages.start * 4096..pages.end * 4096);
    let has_swap_space = rustix::system::sysinfo().totalswap > 0;
    let expected = (!has_swap_space).then(|| used.to_vec());
    assert_eq!(memory.used_positions(), expected);
    let (copy, file) = copy(&memory);
    assert_eq!(copy.read::<u64>(address(9)).unwrap(), 5);
    assert_eq!(file.metadata().unwrap().blocks(), 16);
}

#[test]
fn a_streamed_copy_is_identical() {
    let original = memory();
    // The positions surround the gap between the regions, and the end of a piece.
    for page in [0, 1, 255, 256, 257, 258, PAGES - 1] {
        let content = [u8::try_from(page % 251).unwrap() + 1; 4096];
        original.write(address(page), &content).unwrap();
    }
    let received = memory();
    let mut sizes = Vec::new();
    let outcome = original.read_parts_of_whole_file(
        [0..5 * 4096, 5 * 4096..PAGES * 4096],
        |size| {
            sizes.push(size);
            true
        },
        |position, data| received.write_to_part_of_whole_file(position, data),
    );
    assert_eq!(outcome.unwrap(), ControlFlow::Continue(()));
    assert_eq!(sizes.iter().sum::<u64>(), PAGES * 4096);
    let read = |memory: &GuestMemory| {
        let mut content = Vec::new();
        for page in 0..PAGES {
            let bytes: [u8; 4096] = memory.read(address(page)).unwrap();
            content.extend(bytes);
        }
        content
    };
    assert!(read(&original) == read(&received));
    // A write can span both regions, but not the end of the file.
    let both = 258 * 4096 - 1;
    received.write_to_part_of_whole_file(both, b"xy").unwrap();
    assert_eq!(received.read::<u8>(address(258)).unwrap(), b'y');
    let end = PAGES * 4096 - 1;
    received
        .write_to_part_of_whole_file(end, b"xy")
        .unwrap_err();
    // The operation is cancelled.
    let outcome = original.read_parts_of_whole_file(
        iter::once(0..4096),
        |_| false,
        |_, _| Err(MemoryError::FileLost),
    );
    assert_eq!(outcome.unwrap(), ControlFlow::Break(()));
}

#[test]
fn common_parts_are_in_both_lists() {
    let used = [0..3, 5..9, 9..12, 20..30];
    let usable = [1..2, 2..6, 8..10, 12..25, 40..50];
    let common = [1..2, 2..3, 5..6, 8..9, 9..10, 20..25];
    assert_eq!(common_parts(&used, &usable), common);
    assert_eq!(common_parts(&usable, &used), common);
    assert_eq!(common_parts(&used, &[]), []);
}
