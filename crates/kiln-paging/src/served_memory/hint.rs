//! The hints to a server about the working set of the guest, and about the memory that the guest
//! already has.

use std::collections::BTreeSet;
use std::ops::Range;

use kiln_memory_protocol::{KilnMessage, PIECE_SIZE, Part};

/// The maximum number of ranges per hint, so that a hint fits into a message.
const MAX_PARTS: usize = 1000;

/// Returns the hints for these positions in a memory of this size. The ranges are complete pieces,
/// because a server provides at least one piece at a time.
pub(super) fn of(
    positions: impl IntoIterator<Item = Range<u64>>,
    memory_size: u64,
) -> Vec<KilnMessage> {
    // The positions can be far beyond the end, and would then have too many pieces.
    let numbers = positions.into_iter().flat_map(|part| {
        let end = part.end.min(memory_size);
        part.start / PIECE_SIZE..end.div_ceil(PIECE_SIZE)
    });
    // Many of the positions are in the same piece.
    let numbers: BTreeSet<_> = numbers.collect();
    let starts = numbers
        .into_iter()
        .map(|number| number.saturating_mul(PIECE_SIZE));
    let parts: Vec<_> = starts
        .map(|position| Part {
            position,
            size: PIECE_SIZE.min(memory_size.saturating_sub(position)),
        })
        .collect();
    let hints = parts.chunks(MAX_PARTS).map(|ranges| KilnMessage::Soon {
        ranges: ranges.to_vec(),
    });
    hints.collect()
}

/// Returns the messages about these present ranges.
pub(super) fn of_present(ranges: impl IntoIterator<Item = Range<u64>>) -> Vec<KilnMessage> {
    let parts: Vec<_> = ranges.into_iter().map(Part::from).collect();
    let messages = parts.chunks(MAX_PARTS).map(|ranges| KilnMessage::Present {
        ranges: ranges.to_vec(),
    });
    messages.collect()
}

#[cfg(test)]
mod tests {
    use kiln_message_socket::MAX_MESSAGE_SIZE;

    use super::*;

    #[test]
    fn hints_have_no_duplicates_and_end_with_the_memory() {
        let size = 2 * PIECE_SIZE + 4096;
        let hints = of([PIECE_SIZE..size, PIECE_SIZE - 1..PIECE_SIZE + 1], size);
        let part = |position, size| Part { position, size };
        let ranges = vec![
            part(0, PIECE_SIZE),
            part(PIECE_SIZE, PIECE_SIZE),
            part(2 * PIECE_SIZE, 4096),
        ];
        assert_eq!(hints, [KilnMessage::Soon { ranges }]);
        assert_eq!(of([], size), []);
        // The working set can come from a guest with more memory.
        let beyond = PIECE_SIZE..3 * PIECE_SIZE;
        assert_eq!(of(std::iter::once(beyond), PIECE_SIZE), []);
    }

    #[test]
    fn a_huge_range_costs_only_the_pieces_of_the_memory() {
        // The size of the memory in a snapshot is untrusted, and with it that of a working set.
        let hints = of(std::iter::once(0..u64::MAX), 4096);
        let ranges = vec![Part {
            position: 0,
            size: 4096,
        }];
        assert_eq!(hints, [KilnMessage::Soon { ranges }]);
    }

    #[test]
    fn each_message_has_a_valid_size() {
        // The largest positions have the most digits.
        let last = u64::MAX / PIECE_SIZE * PIECE_SIZE;
        let hints = of(std::iter::once(last - 1500 * PIECE_SIZE..last), last);
        assert_eq!(hints.len(), 2);
        let present = (0..1500).map(|number| last - number * 4096..last);
        let present = of_present(present);
        assert_eq!(present.len(), 2);
        for hint in hints.into_iter().chain(present) {
            assert!(serde_json::to_vec(&hint).unwrap().len() < MAX_MESSAGE_SIZE);
        }
    }
}
