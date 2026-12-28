//! Layout of the RAM in the guest address space.

use std::iter;

use kiln_units::{ByteSize, GuestAddress};

use crate::{GuestMemory, PluggableRange};

/// A range of guest addresses in RAM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RamRange {
    /// The first address.
    pub start: GuestAddress,
    /// The size.
    pub size: ByteSize,
}

impl RamRange {
    /// Returns whether the range contains an address.
    #[must_use]
    pub fn contains(&self, address: GuestAddress) -> bool {
        let offset = address.checked_offset_from(self.start);
        offset.is_some_and(|offset| offset < self.size)
    }
}

/// The start of the device gap on x86-64. The last GiB below 4 GiB contains the interrupt
/// controllers and all devices that require 32-bit addresses.
const X86_64_GAP_START: ByteSize = ByteSize::from_gib(3);

/// The end of the device gap.
const X86_64_HIGH_START: GuestAddress = GuestAddress::new(4 << 30);

/// The start of RAM on aarch64. The addresses below are for devices, so a device can have the same
/// address as on x86-64.
const AARCH64_START: GuestAddress = GuestAddress::new(4 << 30);

/// Returns the layout of `size` of RAM on x86-64: from address zero, and above 4 GiB for the part
/// that does not fit below the device gap.
#[must_use]
pub fn x86_64_layout(size: ByteSize) -> Vec<RamRange> {
    let low = RamRange {
        start: GuestAddress::default(),
        size: size.min(X86_64_GAP_START),
    };
    let high = size
        .checked_sub(X86_64_GAP_START)
        .filter(|size| *size > ByteSize::ZERO)
        .map(|size| RamRange {
            start: X86_64_HIGH_START,
            size,
        });
    iter::once(low).chain(high).collect()
}

/// Returns the layout of `size` of RAM on aarch64: a single range above the devices.
#[must_use]
pub fn aarch64_layout(size: ByteSize) -> Vec<RamRange> {
    vec![RamRange {
        start: AARCH64_START,
        size,
    }]
}

/// The alignment of the hotplug range. Linux adds memory in blocks, which have this size in guests
/// with a large amount of memory, and ignores partial blocks.
const PLUGGABLE_ALIGNMENT: u64 = 2 << 30;

/// Returns the range for memory that is plugged while the guest runs. It has at least `size`.
/// Returns `None` if the address space is exhausted.
#[must_use]
pub fn pluggable_range(
    boot_layout: &[RamRange],
    size: ByteSize,
    block_size: ByteSize,
) -> Option<PluggableRange> {
    let last = boot_layout.last()?;
    let end = last.start.checked_add(last.size)?.max(X86_64_HIGH_START);
    // There is always a gap, as between all ranges.
    let start = end.as_u64().checked_add(1)?;
    let alignment = block_size.as_u64().max(PLUGGABLE_ALIGNMENT);
    let start = start.checked_next_multiple_of(alignment)?;
    let size = size.as_u64().checked_next_multiple_of(alignment)?;
    start.checked_add(size)?;
    Some(PluggableRange {
        range: RamRange {
            start: GuestAddress::new(start),
            size: ByteSize::from_bytes(size),
        },
        block_size,
    })
}

/// The alignment of an attached file in the guest address space. A guest with huge pages of 1 GiB
/// can use them for the file, and the file shares no memory section of Linux (128 MiB) with RAM.
const ATTACHED_FILE_ALIGNMENT: u64 = 1 << 30;

/// Returns the first range for an attached file of this size behind `ram`, which is the last range
/// of RAM, without an overlap with the `used` ranges of other files. Returns `None` if the address
/// space is exhausted.
pub(crate) fn free_range(ram: RamRange, used: &[RamRange], size: ByteSize) -> Option<RamRange> {
    let ranges = iter::once(&ram).chain(used);
    let ranges = ranges.filter_map(|previous| range_after(*previous, size));
    let free = ranges.filter(|range| used.iter().all(|other| are_apart(*range, *other)));
    free.min_by_key(|range| range.start)
}

/// Returns the range for an attached file of this size at a requested address, or `None` if
/// [`free_range`] could never return this address, or if the range overlaps another file.
pub(crate) fn range_at(
    ram: RamRange,
    used: &[RamRange],
    start: GuestAddress,
    size: ByteSize,
) -> Option<RamRange> {
    let first = range_after(ram, size)?;
    let range = RamRange {
        start,
        size: first.size,
    };
    let is_valid = start >= first.start
        && start.as_u64().is_multiple_of(ATTACHED_FILE_ALIGNMENT)
        && start.checked_add(range.size).is_some()
        && used.iter().all(|other| are_apart(range, *other));
    is_valid.then_some(range)
}

/// Returns whether there is a gap between two ranges, as between all ranges of guest memory.
fn are_apart(one: RamRange, other: RamRange) -> bool {
    let is_before = |first: RamRange, second: RamRange| {
        let end = first.start.checked_add(first.size);
        end.is_some_and(|end| end < second.start)
    };
    is_before(one, other) || is_before(other, one)
}

/// Returns the range for an attached file of this size behind another range. Returns `None` if the
/// address space is exhausted.
fn range_after(previous: RamRange, size: ByteSize) -> Option<RamRange> {
    let end = previous.start.checked_add(previous.size)?;
    // No range of the guest is below this address, which is behind all devices.
    let end = end.max(X86_64_HIGH_START).as_u64();
    let start = end
        .checked_add(1)?
        .checked_next_multiple_of(ATTACHED_FILE_ALIGNMENT)?;
    let unit = GuestMemory::ATTACHED_FILE_UNIT.as_u64();
    let size = size.as_u64().checked_next_multiple_of(unit)?;
    start.checked_add(size)?;
    Some(RamRange {
        start: GuestAddress::new(start),
        size: ByteSize::from_bytes(size),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_guest_has_one_range() {
        let size = ByteSize::from_mib(512);
        assert_eq!(
            x86_64_layout(size),
            [RamRange {
                start: GuestAddress::new(0),
                size
            }]
        );
        let full = x86_64_layout(ByteSize::from_gib(3));
        assert_eq!(full.len(), 1);
    }

    #[test]
    fn a_large_guest_has_a_gap_below_four_gibibytes() {
        let layout = x86_64_layout(ByteSize::from_gib(8));
        let [low, high] = layout.as_slice() else {
            panic!("{layout:?}");
        };
        assert_eq!(low.size, ByteSize::from_gib(3));
        assert_eq!(high.start, GuestAddress::new(0x1_0000_0000));
        assert_eq!(high.size, ByteSize::from_gib(5));
    }

    #[test]
    fn an_attached_file_follows_all_other_ranges() {
        let gibibyte = |number: u64| GuestAddress::new(number << 30);
        let size = ByteSize::from_bytes(1);
        for (boot, start) in [(1, 5), (3, 5), (4, 6), (300, 302)] {
            let boot = x86_64_layout(ByteSize::from_gib(boot));
            let file = range_after(*boot.last().unwrap(), size).unwrap();
            assert_eq!(file.start, gibibyte(start));
            assert_eq!(file.size, ByteSize::from_mib(2));
            let next = range_after(file, ByteSize::from_gib(3)).unwrap();
            assert_eq!(next.start, gibibyte(start + 1));
            assert_eq!(range_after(next, size).unwrap().start, gibibyte(start + 5));
        }
        let last = RamRange {
            start: GuestAddress::new(u64::MAX - 4096),
            size,
        };
        assert_eq!(range_after(last, size), None);
    }

    #[test]
    fn the_hotplug_range_follows_boot_memory() {
        for (boot, start) in [(1, 6), (3, 6), (4, 6), (5, 8), (8, 10)] {
            let boot = x86_64_layout(ByteSize::from_gib(boot));
            let size = ByteSize::from_gib(1);
            let block_size = ByteSize::from_mib(2);
            let more = pluggable_range(&boot, size, block_size).unwrap();
            assert!(more.is_valid());
            assert_eq!(more.range.size, ByteSize::from_gib(2));
            assert_eq!(more.range.start, GuestAddress::new(start << 30), "{more:?}");
        }
    }

    #[test]
    fn a_file_uses_the_first_gap_that_is_large_enough() {
        let gib = |start: u64| GuestAddress::new(start << 30);
        let range = |start, size| RamRange {
            start: gib(start),
            size: ByteSize::from_gib(size),
        };
        let ram = range(4, 2);
        // The gap from 7 GiB to 9 GiB is free. A file never touches the next range.
        let used = [range(9, 1), range(12, 3)];
        for (size, start) in [(1, 7), (2, 16), (5, 16)] {
            let free = free_range(ram, &used, ByteSize::from_gib(size));
            assert_eq!(free, Some(range(start, size)), "{size} GiB");
        }
        let small = ByteSize::from_bytes(1);
        let first = free_range(ram, &[], small).unwrap();
        assert_eq!((first.start, first.size), (gib(7), ByteSize::from_mib(2)));
        assert_eq!(range_at(ram, &used, gib(7), small), Some(first));
        assert_eq!(range_at(ram, &used, gib(8), ByteSize::from_gib(1)), None);
        assert_eq!(free_range(ram, &[], ByteSize::from_bytes(u64::MAX)), None);
    }
}
