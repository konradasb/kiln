//! The memory that a kernel uses early in its boot.
//!
//! The host clears each huge page at the first access of the guest. The vCPU waits for this, up to
//! 400 µs per page on the lab host. During its boot, Linux touches about twenty huge pages, always
//! in the same regions. Kiln can therefore touch them in another thread while the guest runs.

use kiln_memory::{GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

use crate::kernel::PlacedKernel;

/// The amount of memory after the image that Linux uses before the start of init.
const BEHIND_KERNEL: ByteSize = ByteSize::from_mib(20);

/// The amount of memory that Linux uses at the end of RAM, in addition to its page descriptors.
const AT_END: ByteSize = ByteSize::from_mib(4);

/// The maximum size of the touched part of an image. The limit matters for images with large gaps.
const MAXIMUM_IMAGE: ByteSize = ByteSize::from_mib(128);

/// The ratio between RAM and the page descriptors of Linux, which need 64 bytes per 4 KiB page.
const RAM_PER_PAGE_LIST: u64 = 64;

/// The ratio between RAM and the maximum amount of touched memory outside the kernel image. Other
/// kernels than Linux may never use this memory.
const RAM_PER_EARLY_MEMORY: u64 = 8;

/// Returns the ranges that a kernel uses early, in the order of their use.
pub(crate) fn early_memory(memory: &GuestMemory, kernel: &PlacedKernel<'_>) -> Vec<RamRange> {
    let ram: Vec<_> = memory.boot_ranges().collect();
    let total = ram.iter().map(|range| range.size.as_u64()).sum::<u64>();
    // The loader skips zeros in the image, so parts of it may still be untouched.
    let image_end = kernel.start.checked_add(MAXIMUM_IMAGE);
    let image_end = image_end.map_or(kernel.end, |end| end.min(kernel.end));
    let mut ranges: Vec<_> = range(kernel.start, image_end).into_iter().collect();
    let mut left = total / RAM_PER_EARLY_MEMORY;
    if let Some((last, end)) = ram
        .last()
        .and_then(|last| Some((last, last.start.checked_add(last.size)?)))
    {
        // On x86-64, the last range can be small. The gap for devices is below it.
        let size = AT_END.as_u64() + total / RAM_PER_PAGE_LIST;
        let size = size.min(left).min(last.size.as_u64());
        left -= size;
        let start = GuestAddress::new(end.as_u64().saturating_sub(size)).max(kernel.end);
        ranges.extend(range(start, end));
        let behind = ByteSize::from_bytes(left.min(BEHIND_KERNEL.as_u64()));
        let behind = kernel.end.checked_add(behind).unwrap_or(kernel.end);
        ranges.extend(range(kernel.end, behind.min(start)));
    }
    ranges
}

/// Subtracts the ranges in `left_out` from `ranges`, and preserves the order.
#[must_use]
pub fn without(ranges: &[RamRange], left_out: &[RamRange]) -> Vec<RamRange> {
    let mut left = ranges.to_vec();
    for hole in left_out {
        let end = |of: &RamRange| of.start.checked_add(of.size).unwrap_or(of.start);
        let split = left.iter().flat_map(|whole| {
            let before = range(whole.start, end(whole).min(hole.start));
            let behind = range(whole.start.max(end(hole)), end(whole));
            before.into_iter().chain(behind)
        });
        left = split.collect();
    }
    left
}

/// Returns the range between two addresses, unless it is empty.
fn range(start: GuestAddress, end: GuestAddress) -> Option<RamRange> {
    let size = end.checked_offset_from(start)?;
    (size > ByteSize::ZERO).then_some(RamRange { start, size })
}

#[cfg(test)]
mod tests {
    use kiln_memory::{Backing, x86_64_layout};

    use super::*;

    /// Returns the ranges for a kernel from 16 to 58 MiB, in MiB.
    fn ranges(ram: ByteSize) -> Vec<(u64, u64)> {
        let memory = GuestMemory::new(&x86_64_layout(ram), Backing::Private).unwrap();
        let kernel = PlacedKernel {
            images: Vec::new(),
            start: GuestAddress::new(16 << 20),
            end: GuestAddress::new(58 << 20),
        };
        let ranges = early_memory(&memory, &kernel).into_iter();
        ranges
            .map(|range| (range.start.as_u64() >> 20, range.size.as_u64() >> 20))
            .collect()
    }

    #[test]
    fn early_memory_is_the_image_the_end_of_ram_and_the_memory_after_the_image() {
        let ranges_of_512_mib = [(16, 42), (500, 12), (58, 20)];
        assert_eq!(ranges(ByteSize::from_mib(512)), ranges_of_512_mib);
        // The last part of RAM is above the gap for devices.
        let ranges_of_8_gib = [(16, 42), (9 * 1024 - 132, 132), (58, 20)];
        assert_eq!(ranges(ByteSize::from_gib(8)), ranges_of_8_gib);
    }

    #[test]
    fn early_memory_is_never_in_the_gap_for_devices() {
        let ram = ByteSize::from_mib(3 * 1024 + 8);
        assert_eq!(ranges(ram), [(16, 42), (4 * 1024, 8), (58, 20)]);
    }

    #[test]
    fn ranges_can_be_subtracted_at_any_position() {
        let range = |(start, size)| RamRange {
            start: GuestAddress::new(start),
            size: ByteSize::from_bytes(size),
        };
        let left = |left_out: &[(u64, u64)]| {
            let left_out: Vec<_> = left_out.iter().copied().map(range).collect();
            let left = without(&[(100, 50), (10, 20)].map(range), &left_out);
            let left = left
                .iter()
                .map(|range| (range.start.as_u64(), range.size.as_u64()));
            left.collect::<Vec<_>>()
        };
        assert_eq!(left(&[]), [(100, 50), (10, 20)]);
        assert_eq!(left(&[(50, 50), (150, 9)]), [(100, 50), (10, 20)]);
        assert_eq!(left(&[(110, 10)]), [(100, 10), (120, 30), (10, 20)]);
        assert_eq!(left(&[(90, 20), (140, 20)]), [(110, 30), (10, 20)]);
        assert_eq!(left(&[(0, 110), (110, 90)]), []);
    }

    #[test]
    fn early_memory_is_limited_in_small_guests() {
        assert_eq!(
            ranges(ByteSize::from_mib(128)),
            [(16, 42), (122, 6), (58, 10)]
        );
        assert_eq!(ranges(ByteSize::from_mib(64)), [(16, 42), (59, 5), (58, 1)]);
        assert_eq!(ranges(ByteSize::from_mib(58)), [(16, 42)]);
    }
}
