//! The page numbers in a request.

use kiln_memory::{GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};
use kiln_virtio::{Chain, QueueError};

use crate::registers::PAGE_SIZE;

/// The maximum number of pages per request. The host does not reclaim any further pages.
///
/// Linux names 256 pages per request, and Windows names more. The virtio specification has no
/// limit, but each page can take a system call, and other devices wait for the request to end.
const MAX_PAGES: usize = 4096;

/// The size of a page number.
const NUMBER_SIZE: usize = size_of::<u32>();

/// Returns the pages in a request as merged ranges.
///
/// # Errors
///
/// Fails if the list is not in RAM. The page numbers themselves are not checked.
pub(crate) fn read(memory: &GuestMemory, chain: &Chain) -> Result<Vec<RamRange>, QueueError> {
    let mut readable = chain.readable();
    let limit = ByteSize::from_usize(MAX_PAGES * NUMBER_SIZE);
    let size = readable.size().min(limit);
    let mut bytes = vec![0; size.as_usize()];
    let mut rest = bytes.as_mut_slice();
    for part in readable.take(size)?.parts() {
        // The parts have exactly the requested size.
        let Some((front, others)) = rest.split_at_mut_checked(part.size.as_usize()) else {
            break;
        };
        memory.read_bytes(part.address, front)?;
        rest = others;
    }
    let numbers = bytes.as_chunks().0.iter().copied();
    Ok(joined(numbers.map(u32::from_le_bytes).collect()))
}

/// Merges adjacent pages, for both ascending and descending order.
fn joined(mut numbers: Vec<u32>) -> Vec<RamRange> {
    numbers.sort_unstable();
    numbers.dedup();
    let next_to = |one: &u32, other: &u32| one.checked_add(1) == Some(*other);
    let ranges = numbers.chunk_by(next_to).filter_map(|pages| {
        let first = u64::from(*pages.first()?);
        let count = ByteSize::from_usize(pages.len()).as_u64();
        Some(RamRange {
            start: GuestAddress::new(first.checked_mul(PAGE_SIZE)?),
            size: ByteSize::from_bytes(count.checked_mul(PAGE_SIZE)?),
        })
    });
    ranges.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_pages_are_merged() {
        let ranges = joined(vec![9, 3, 2, 4, 7, 3, u32::MAX, u32::MAX - 1]);
        let ranges = ranges.iter().map(|range| {
            (
                range.start.as_u64() / PAGE_SIZE,
                range.size.as_u64() / PAGE_SIZE,
            )
        });
        let expected = [(2, 3), (7, 1), (9, 1), (u64::from(u32::MAX) - 1, 2)];
        assert!(ranges.eq(expected));
        assert_eq!(joined(Vec::new()), []);
    }
}
