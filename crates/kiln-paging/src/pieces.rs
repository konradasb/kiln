//! The division of guest memory into pieces, and the pieces with data in a snapshot.

use std::collections::BTreeSet;
use std::ops::Range;

use kiln_memory::{GuestMemory, MemoryError, RamRange};
use kiln_snapshot::MemoryChain;
use kiln_units::ByteSize;

/// The size of a piece: a huge page.
const PIECE: ByteSize = ByteSize::from_mib(2);

/// Returns the present RAM ranges of a guest. Unplugged memory blocks are not included, because
/// they have no content.
pub(crate) fn ranges_of(memory: &GuestMemory) -> Vec<RamRange> {
    joined(&memory.usable_ranges().collect::<Vec<_>>())
}

/// Returns the pieces for which a file has data, in order. Fails if a file is too small.
pub(crate) fn pieces_with_data(
    memory: &GuestMemory,
    files: &MemoryChain,
) -> Result<Vec<RamRange>, MemoryError> {
    let in_full = memory.pieces_with_data(files.full(), PIECE)?;
    let in_full: BTreeSet<_> = in_full.into_iter().map(|piece| piece.start).collect();
    let pieces = ranges_of(memory).into_iter().flat_map(pieces_of);
    let has_data = |piece: &RamRange| {
        in_full.contains(&piece.start) || files.has_changes(&positions_of(memory, *piece))
    };
    let pieces = pieces.filter(has_data).collect();
    // The guest would read zeros in place of missing data at the end of a file.
    files
        .files()
        .try_for_each(|file| memory.check_whole_file(file))?;
    Ok(pieces)
}

/// Returns the position of a piece in a file.
pub(crate) fn positions_of(memory: &GuestMemory, piece: RamRange) -> Range<u64> {
    // Every piece is in RAM. For any other address, nothing would be read.
    let start = memory.position_in_whole_file(piece.start).unwrap_or(0);
    start..start.saturating_add(piece.size.as_u64())
}

/// Merges adjacent parts, which must be in order.
pub(crate) fn joined(parts: &[RamRange]) -> Vec<RamRange> {
    let mut ranges: Vec<RamRange> = Vec::new();
    for part in parts {
        let last = ranges.last_mut();
        let last = last.filter(|last| last.start.checked_add(last.size) == Some(part.start));
        match last.and_then(|last| Some((last.size.checked_add(part.size)?, last))) {
            Some((size, last)) => last.size = size,
            None => ranges.push(*part),
        }
    }
    ranges
}

/// Returns the pieces of a range.
pub(crate) fn pieces_of(range: RamRange) -> impl Iterator<Item = RamRange> {
    let mut rest = Some(range);
    std::iter::from_fn(move || {
        let RamRange { start, size } = rest.filter(|rest| rest.size > ByteSize::ZERO)?;
        let piece = RamRange {
            start,
            size: size.min(PIECE),
        };
        let after = start
            .checked_add(piece.size)
            .zip(size.checked_sub(piece.size));
        rest = after.map(|(start, size)| RamRange { start, size });
        Some(piece)
    })
}

#[cfg(test)]
mod tests {
    use kiln_units::GuestAddress;
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn pieces_make_up_their_range(pages in 1_u64..5000, start in 0_u64..4) {
            let range = RamRange {
                start: GuestAddress::new(start << 32),
                size: ByteSize::from_bytes(pages * 4096),
            };
            let pieces: Vec<_> = pieces_of(range).collect();
            prop_assert!(pieces.iter().all(|piece| piece.size <= PIECE));
            prop_assert_eq!(joined(&pieces), [range]);
            // Without every second piece, no two are adjacent.
            let some: Vec<_> = pieces.into_iter().step_by(2).collect();
            prop_assert_eq!(joined(&some), some);
        }
    }
}
