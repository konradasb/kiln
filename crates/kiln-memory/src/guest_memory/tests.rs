//! Tests of access by guest address.

use std::fs;
use std::num::NonZeroUsize;

use proptest::prelude::*;

use super::*;
use crate::shared_write_log::take_word;
use crate::{Backing, MemoryState, pluggable_range, x86_64_layout};

mod attached_files;
mod mapped_files;
mod reserved_pages;

/// Two small regions with a gap between them.
const LAYOUT: [RamRange; 2] = [
    RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_kib(8),
    },
    RamRange {
        start: GuestAddress::new(0x4000),
        size: ByteSize::from_kib(4),
    },
];

fn memory() -> GuestMemory {
    GuestMemory::new(&LAYOUT, Backing::Memfd).unwrap()
}

#[test]
fn values_are_read_back_from_every_region() {
    let memory = memory();
    for address in [0, 0x1ffc, 0x4000, 0x4ffc].map(GuestAddress::new) {
        memory.write(address, &0xdead_beef_u32).unwrap();
        assert_eq!(memory.read::<u32>(address).unwrap(), 0xdead_beef);
    }
}

#[test]
fn an_access_outside_ram_has_no_effect() {
    let memory = memory();
    for address in [0x1ffd, 0x2000, 0x3fff, 0x4ffd, 0x5000, u64::MAX].map(GuestAddress::new) {
        let written = memory.write(address, &u32::MAX);
        assert!(
            matches!(written, Err(MemoryError::OutOfBounds { .. })),
            "{address}"
        );
        assert!(memory.host_range(address, ByteSize::from_bytes(4)).is_err());
    }
    let mut last = [1; 3];
    memory
        .read_bytes(GuestAddress::new(0x1ffd), &mut last)
        .unwrap();
    assert_eq!(last, [0; 3]);
}

#[test]
fn a_huge_size_does_not_wrap() {
    let memory = memory();
    let size = ByteSize::from_bytes(u64::MAX);
    assert!(memory.host_range(GuestAddress::new(0x1000), size).is_err());
}

#[test]
fn a_ring_index_must_be_aligned() {
    let memory = memory();
    memory.store_release(GuestAddress::new(2), 7).unwrap();
    assert_eq!(memory.load_acquire(GuestAddress::new(2)).unwrap(), 7);
    let misaligned = memory.load_acquire(GuestAddress::new(3));
    assert!(matches!(misaligned, Err(MemoryError::Misaligned { .. })));
    assert!(memory.load_acquire(GuestAddress::new(0x2000)).is_err());
}

#[test]
fn a_word_must_be_aligned_to_be_taken() {
    let memory = memory();
    memory.write(GuestAddress::new(8), &7_u64).unwrap();
    let mapping = &memory.shared.regions[0].mapping;
    assert_eq!(mapping.atomic_u64(4, take_word), None);
    assert_eq!(mapping.atomic_u64(0x2000, take_word), None);
    assert_eq!(
        [(); 2].map(|()| mapping.atomic_u64(8, take_word)),
        [Some(7), Some(0)]
    );
}

#[test]
fn every_kind_of_write_is_tracked() {
    let memory = memory();
    memory.write(GuestAddress::new(0), &1_u8).unwrap();
    assert_eq!(memory.take_written_pages(), []);

    memory.track_written_pages();
    memory.write(GuestAddress::new(0x1000), &1_u8).unwrap();
    memory
        .clone()
        .store_release(GuestAddress::new(0x4000), 1)
        .unwrap();
    let [low, high] = LAYOUT;
    let written = |low_pages, high_pages| {
        [
            WrittenRange {
                range: low,
                pages: vec![low_pages],
            },
            WrittenRange {
                range: high,
                pages: vec![high_pages],
            },
        ]
    };
    assert_eq!(memory.take_written_pages(), written(0b10, 0b1));
    assert_eq!(memory.take_written_pages(), written(0, 0));
}

#[test]
fn a_range_is_marked_as_written_on_drop() {
    let memory = memory();
    memory.track_written_pages();
    let size = ByteSize::from_kib(4);
    let in_flight = memory
        .writable_host_range(GuestAddress::new(0x800), size)
        .unwrap();
    assert!(
        memory
            .take_written_pages()
            .iter()
            .all(|range| range.pages == [0])
    );
    drop(in_flight);
    assert_eq!(memory.take_written_pages()[0].pages, [0b11]);

    memory.host_range(GuestAddress::new(0), size).unwrap();
    assert_eq!(memory.take_written_pages()[0].pages, [0]);
}

#[test]
fn a_range_in_flight_at_the_start_of_tracking_is_marked() {
    let memory = memory();
    let size = ByteSize::from_kib(4);
    let in_flight = memory
        .writable_host_range(GuestAddress::new(0x1000), size)
        .unwrap();
    memory.track_written_pages();
    drop(in_flight);
    assert_eq!(memory.take_written_pages()[0].pages, [0b10]);
}

#[test]
fn the_size_of_the_missing_content_becomes_smaller() {
    let memory = memory();
    assert_eq!(memory.state(), MemoryState::Resident);
    let page = ByteSize::from_kib(4);
    memory.declare_missing(ByteSize::from_kib(12));
    for missing in [12, 8, 4].map(ByteSize::from_kib) {
        assert_eq!(memory.state(), MemoryState::Restoring { missing });
        memory.declare_provided(page);
    }
    assert_eq!(memory.state(), MemoryState::Resident);
}

/// Returns whether a forked process would inherit the first region.
fn is_inherited(memory: &GuestMemory) -> bool {
    let range = memory.host_range(LAYOUT[0].start, LAYOUT[0].size).unwrap();
    let start = range.as_ptr().addr();
    let mappings = fs::read_to_string("/proc/self/smaps").unwrap();
    let contains_start = |line: &str| {
        let addresses = line.split(' ').next()?.split_once('-')?;
        let first = usize::from_str_radix(addresses.0, 16).ok()?;
        let end = usize::from_str_radix(addresses.1, 16).ok()?;
        Some((first..end).contains(&start))
    };
    let mut lines = mappings.lines();
    lines
        .find(|line| contains_start(line) == Some(true))
        .unwrap();
    let flags = lines.find_map(|line| line.strip_prefix("VmFlags:"));
    // The kernel calls this flag `VM_DONTCOPY`.
    !flags.unwrap().split(' ').any(|flag| flag == "dc")
}

#[test]
fn memory_is_excluded_only_from_the_forks_of_one_function() {
    let memory = memory();
    assert!(is_inherited(&memory));
    #[expect(unsafe_code, reason = "the function does not fork")]
    // SAFETY: the function does not fork.
    let during = unsafe { memory.exclude_from_forks(|| is_inherited(&memory)) };
    assert!(!during.unwrap());
    assert!(is_inherited(&memory));
}

#[test]
fn clones_share_the_memory() {
    let memory = memory();
    memory
        .clone()
        .write(GuestAddress::new(0x10), &5_u8)
        .unwrap();
    assert_eq!(memory.read::<u8>(GuestAddress::new(0x10)).unwrap(), 5);
}

#[test]
fn regions_are_consecutive_in_the_file() {
    use std::os::unix::fs::FileExt;

    let memory = memory();
    memory.write(GuestAddress::new(0x4000), &0x55_u8).unwrap();
    let mut byte = [0];
    memory
        .file()
        .unwrap()
        .read_exact_at(&mut byte, 0x2000)
        .unwrap();
    assert_eq!(byte, [0x55]);
    assert_eq!(memory.regions().count(), 2);
    assert!(
        memory.file().unwrap().set_len(0).is_err(),
        "the memfd must be sealed"
    );
}

#[test]
fn private_memory_is_zeroed_and_aligned() {
    let layout = x86_64_layout(ByteSize::from_mib(5));
    let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
    assert!(memory.file().is_none());
    for (range, host) in memory.regions() {
        assert!(host.as_ptr().addr().is_multiple_of(2 << 20), "{host:?}");
        let last = range.start.checked_add(range.size).unwrap();
        let last = GuestAddress::new(last.as_u64() - 8);
        assert_eq!(memory.read::<u64>(last).unwrap(), 0);
        memory.write(last, &7_u64).unwrap();
        assert_eq!(memory.read::<u64>(last).unwrap(), 7);
    }
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support inline assembly")]
fn instructions_are_written_like_other_bytes() {
    let memory = memory();
    let start = LAYOUT[0].start;
    memory.write_instructions(start, &[0xcc, 1, 2]).unwrap();
    let mut bytes = [0; 4];
    memory.read_bytes(start, &mut bytes).unwrap();
    assert_eq!(bytes, [0xcc, 1, 2, 0]);
    memory.write_instructions(start, &[]).unwrap();
    let beyond = GuestAddress::new(u64::MAX - 1);
    memory.write_instructions(beyond, &[1]).unwrap_err();
}

#[test]
fn allocation_preserves_the_content() {
    let memory = memory();
    let bytes: Vec<u8> = (0..=u8::MAX).cycle().take(0x2000).collect();
    let start = LAYOUT[0].start;
    memory.write_bytes(start, &bytes).unwrap();
    for (offset, size) in [(0, 0x2000), (0xfff, 2), (0x801, 0x1000), (5, 0)] {
        let range = RamRange {
            start: start.checked_add(ByteSize::from_bytes(offset)).unwrap(),
            size: ByteSize::from_bytes(size),
        };
        memory.touch(range).unwrap();
    }
    let mut after = vec![0; bytes.len()];
    memory.read_bytes(start, &mut after).unwrap();
    assert_eq!(after, bytes);
    let beyond = RamRange {
        start,
        size: ByteSize::from_gib(1),
    };
    let refused = memory.touch(beyond);
    assert!(matches!(refused, Err(MemoryError::OutOfBounds { .. })));
}

#[test]
fn all_memory_is_allocated_by_several_threads() {
    let boot = x86_64_layout(ByteSize::from_mib(150));
    let more = pluggable_range(&boot, ByteSize::from_mib(8), ByteSize::from_mib(2)).unwrap();
    for backing in [Backing::Private, Backing::SmallPages] {
        let memory = GuestMemory::with_pluggable(&boot, Some(more), backing).unwrap();
        let last = GuestAddress::new((150 << 20) - 8);
        memory.write(last, &7_u64).unwrap();
        memory.allocate_all(NonZeroUsize::new(4).unwrap()).unwrap();
        assert_eq!(memory.resident_size(boot[0]).unwrap(), boot[0].size);
        assert_eq!(memory.read::<u64>(last).unwrap(), 7);
        let unplugged = memory.shared.regions[1].mapping.resident_size(0, 1 << 21);
        assert_eq!(unplugged.unwrap().unwrap(), ByteSize::ZERO);
    }
}

#[test]
fn an_unwanted_allocation_ends_early() {
    let boot = x86_64_layout(ByteSize::from_mib(150));
    let memory = GuestMemory::new(&boot, Backing::SmallPages).unwrap();
    memory.allocate_while(&|| false).unwrap();
    assert_eq!(memory.resident_size(boot[0]).unwrap(), ByteSize::ZERO);
    memory.allocate_while(&|| true).unwrap();
    assert_eq!(memory.resident_size(boot[0]).unwrap(), boot[0].size);
}

#[test]
fn a_file_is_read_into_ram_only() {
    use std::io::Write;

    let memory = memory();
    let other = GuestMemory::new(&LAYOUT, Backing::Memfd).unwrap();
    let mut file = other.file().unwrap();
    file.write_all(b"0123456789").unwrap();
    let read = |address, size, position| {
        let size = ByteSize::from_bytes(size);
        memory.read_from_file(GuestAddress::new(address), size, file, position)
    };
    read(0x1ffc, 4, 3).unwrap();
    let read_back: [u8; 4] = memory.read(GuestAddress::new(0x1ffc)).unwrap();
    assert_eq!(&read_back, b"3456");
    assert!(matches!(
        read(0x1ffd, 4, 3),
        Err(MemoryError::OutOfBounds { .. })
    ));
    assert!(matches!(read(0, 2, 0x2fff), Err(MemoryError::File { .. })));
    assert!(matches!(
        read(0, 2, u64::MAX),
        Err(MemoryError::File { .. })
    ));
}

#[test]
fn a_backing_file_must_contain_all_ram() {
    let file = || memory().file().unwrap().try_clone().unwrap();
    let too_large = GuestMemory::new(&x86_64_layout(ByteSize::from_mib(1)), Backing::File(file()));
    assert!(matches!(too_large, Err(MemoryError::FileTooSmall { .. })));
    assert!(GuestMemory::new(&LAYOUT, Backing::File(file())).is_ok());
}

#[test]
fn an_unordered_layout_is_refused() {
    let [first, second] = LAYOUT;
    let touching = RamRange {
        start: GuestAddress::new(0x2000),
        ..second
    };
    let empty = RamRange {
        size: ByteSize::ZERO,
        ..first
    };
    let uneven = RamRange {
        size: ByteSize::from_bytes(100),
        ..first
    };
    let endless = RamRange {
        start: GuestAddress::new(u64::MAX - 0xfff),
        ..first
    };
    for layout in [
        &[second, first][..],
        &[first, first],
        &[first, touching],
        &[empty],
        &[uneven],
        &[endless],
    ] {
        let refused = GuestMemory::new(layout, Backing::Memfd);
        assert!(
            matches!(refused, Err(MemoryError::InvalidLayout { .. })),
            "{layout:?}"
        );
    }
}

proptest! {
    /// Compares every access with the same access to an array without the bytes outside RAM.
    #[test]
    fn accesses_agree_with_a_plain_array(
        writes in prop::collection::vec((0_usize..0x6000, prop::collection::vec(any::<u8>(), 0..64)), 0..20),
    ) {
        let memory = memory();
        let mut model: Vec<Option<u8>> = (0..0x6000)
            .map(|address| matches!(address, 0..0x2000 | 0x4000..0x5000).then_some(0))
            .collect();
        for (address, bytes) in &writes {
            let end = address + bytes.len();
            let guest_address = GuestAddress::new(ByteSize::from_usize(*address).as_u64());
            let is_ram = model.get(*address..end).is_some_and(|range| range.iter().all(Option::is_some));
            let written = memory.write_bytes(guest_address, bytes);
            if !bytes.is_empty() {
                prop_assert_eq!(written.is_ok(), is_ram);
            }
            if is_ram {
                for (slot, byte) in model[*address..end].iter_mut().zip(bytes) {
                    *slot = Some(*byte);
                }
            }
        }
        for range in LAYOUT {
            let start = ByteSize::from_bytes(range.start.as_u64()).as_usize();
            let mut actual = vec![0; range.size.as_usize()];
            memory.read_bytes(range.start, &mut actual).unwrap();
            let expected: Option<Vec<u8>> =
                model[start..start + actual.len()].iter().copied().collect();
            prop_assert_eq!(Some(actual), expected);
        }
    }
}

#[test]
fn only_used_pages_are_resident() {
    for backing in [Backing::Private, Backing::Memfd] {
        // The region is too small for huge pages.
        let ram = RamRange {
            start: GuestAddress::new(0x1000),
            size: ByteSize::from_kib(64),
        };
        let page = ByteSize::from_kib(4);
        let memory = GuestMemory::new(&[ram], backing).unwrap();
        assert_eq!(memory.resident_size(ram).unwrap(), ByteSize::ZERO);
        for address in [0x1000, 0x5000, 0x1_0000].map(GuestAddress::new) {
            memory.write(address, &7_u64).unwrap();
        }
        assert_eq!(memory.resident_size(ram).unwrap(), ByteSize::from_kib(12));
        let first = RamRange { size: page, ..ram };
        assert_eq!(memory.resident_size(first).unwrap(), page);
        memory.forget(first).unwrap();
        assert_eq!(memory.resident_size(ram).unwrap(), ByteSize::from_kib(8));
        let beyond = RamRange {
            start: GuestAddress::new(0x2000),
            ..ram
        };
        assert!(memory.resident_size(beyond).is_err());
        let within_a_page = RamRange {
            start: GuestAddress::new(0x1800),
            size: page,
        };
        assert!(memory.resident_size(within_a_page).is_err());
    }
}

#[test]
fn resident_pages_are_counted_across_several_calls() {
    let ram = RamRange {
        start: GuestAddress::new(0),
        // One call of `mincore` covers 16 MiB.
        size: ByteSize::from_mib(33),
    };
    let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
    for address in (0..ram.size.as_u64()).step_by(4096) {
        memory.write(GuestAddress::new(address), &7_u64).unwrap();
    }
    assert_eq!(memory.resident_size(ram).unwrap(), ram.size);
}

#[test]
fn forgotten_pages_are_zero_and_reusable() {
    for backing in [Backing::Private, Backing::Memfd] {
        let ram = RamRange {
            start: GuestAddress::new(0x1000),
            size: ByteSize::from_kib(64),
        };
        let memory = GuestMemory::new(&[ram], backing).unwrap();
        let pages = [0x1000, 0x2000, 0x3000, 0x4000].map(GuestAddress::new);
        for _ in 0..2 {
            for page in pages {
                memory.write(page, &7_u64).unwrap();
            }
            // The last page is only covered by half.
            let range = RamRange {
                start: pages[1],
                size: ByteSize::from_kib(10),
            };
            memory.forget(range).unwrap();
            let content = pages.map(|page| memory.read::<u64>(page).unwrap());
            assert_eq!(content, [7, 0, 0, 7]);
        }
        let beyond = RamRange {
            start: pages[3],
            size: ram.size,
        };
        assert!(memory.forget(beyond).is_err());
        assert_eq!(memory.read::<u64>(pages[3]).unwrap(), 7);
    }
}

#[test]
fn cleared_memory_is_zero_and_reusable() {
    for backing in [Backing::Private, Backing::Memfd] {
        let ram = RamRange {
            start: GuestAddress::new(0x1000),
            size: ByteSize::from_kib(64),
        };
        let memory = GuestMemory::new(&[ram], backing).unwrap();
        memory.track_written_pages();
        let address = GuestAddress::new(0x3ffc);
        for _ in 0..2 {
            memory.write(address, &u64::MAX).unwrap();
            let _ = memory.take_written_pages();
            memory.clear().unwrap();
            assert_eq!(memory.read::<u64>(address).unwrap(), 0);
            // Every reader of the written pages must learn that all content has changed.
            assert_eq!(memory.take_written_pages()[0].pages, [0xffff]);
        }
    }
}
