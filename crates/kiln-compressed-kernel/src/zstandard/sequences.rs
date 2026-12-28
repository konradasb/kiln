//! The sequences of a block. Each sequence copies literals, and then a match from the history.
//!
//! A sequence consists of three numbers. Each number is the symbol of a [`StateTable`], which
//! stands for a range of numbers, followed by the position in this range.

use super::bits::BackwardBits;
use super::state_table::{Limits, StateDecoder, StateTable};
use crate::DecodeError;
use crate::error::Corrupt;

/// The encoding of one of the three numbers.
struct Encoding {
    /// The limits of a table in a block.
    limits: Limits,
    /// The number of states of each symbol in the predefined table.
    predefined_counts: &'static [i16],
    /// The accuracy of the predefined table.
    predefined_accuracy: u32,
}

/// The encoding of the numbers of literals.
const LITERAL_LENGTHS: Encoding = Encoding {
    limits: Limits {
        accuracy: 9,
        symbols: 36,
    },
    predefined_counts: &[
        4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1,
        1, 1, -1, -1, -1, -1,
    ],
    predefined_accuracy: 6,
};

/// The encoding of the offsets of matches.
const OFFSETS: Encoding = Encoding {
    limits: Limits {
        accuracy: 8,
        symbols: 32,
    },
    predefined_counts: &[
        1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1,
    ],
    predefined_accuracy: 5,
};

/// The encoding of the lengths of matches.
const MATCH_LENGTHS: Encoding = Encoding {
    limits: Limits {
        accuracy: 9,
        symbols: 53,
    },
    predefined_counts: &[
        1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
    ],
    predefined_accuracy: 6,
};

/// The smallest number of literals of each symbol.
const LITERAL_LENGTH_STARTS: [usize; 36] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18, 20, 22, 24, 28, 32, 40, 48, 64,
    128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536,
];

/// The number of bits after each symbol for a number of literals.
const LITERAL_LENGTH_BITS: [u8; 36] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11,
    12, 13, 14, 15, 16,
];

/// The smallest length of a match of each symbol.
const MATCH_LENGTH_STARTS: [usize; 53] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27,
    28, 29, 30, 31, 32, 33, 34, 35, 37, 39, 41, 43, 47, 51, 59, 67, 83, 99, 131, 259, 515, 1027,
    2051, 4099, 8195, 16387, 32771, 65539,
];

/// The number of bits after each symbol for the length of a match.
const MATCH_LENGTH_BITS: [u8; 53] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    1, 1, 1, 1, 2, 2, 3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
];

/// A sequence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Sequence {
    /// The number of literals before the match.
    pub(super) literals: usize,
    /// The distance from the end of the output to the start of the match. It is not zero.
    pub(super) offset: usize,
    /// The length of the match.
    pub(super) length: usize,
}

/// The decoder of the sequences. A block can use the tables of an earlier block again.
#[derive(Debug, Default)]
pub(super) struct SequenceDecoder {
    /// The last table for the numbers of literals.
    literal_lengths: Option<StateTable>,
    /// The last table for the offsets.
    offsets: Option<StateTable>,
    /// The last table for the lengths of matches.
    match_lengths: Option<StateTable>,
    /// The last offsets.
    recent_offsets: RecentOffsets,
}

impl SequenceDecoder {
    /// Decodes the sequences at the end of a block, and calls `execute` for each of them.
    pub(super) fn decode(
        &mut self,
        section: &[u8],
        mut execute: impl FnMut(Sequence) -> Result<(), DecodeError>,
    ) -> Result<(), DecodeError> {
        let (count, rest) = read_count(section)?;
        let Some((modes, rest)) = rest.split_first().filter(|_| count > 0) else {
            // A block without sequences ends here.
            let is_valid = count == 0 && rest.is_empty();
            return is_valid.then_some(()).ok_or(Corrupt.into());
        };
        if modes & 3 != 0 {
            return Err(Corrupt.into());
        }
        let rest = LITERAL_LENGTHS.read_table(modes >> 6, rest, &mut self.literal_lengths)?;
        let rest = OFFSETS.read_table(modes >> 4, rest, &mut self.offsets)?;
        let rest = MATCH_LENGTHS.read_table(modes >> 2, rest, &mut self.match_lengths)?;

        let mut bits = BackwardBits::new(rest)?;
        let mut literal_lengths = start(self.literal_lengths.as_ref(), &mut bits)?;
        let mut offsets = start(self.offsets.as_ref(), &mut bits)?;
        let mut match_lengths = start(self.match_lengths.as_ref(), &mut bits)?;
        for index in 0..count {
            if index > 0 {
                // The three states need at most 26 bits.
                bits.refill();
                literal_lengths.advance(&mut bits)?;
                match_lengths.advance(&mut bits)?;
                offsets.advance(&mut bits)?;
            }
            bits.refill();
            let offset = read_offset(offsets.symbol(), &mut bits)?;
            // The two lengths need at most 32 bits.
            bits.refill();
            let length = usize::from(match_lengths.symbol());
            let length = read_number(length, &MATCH_LENGTH_STARTS, &MATCH_LENGTH_BITS, &mut bits)?;
            let literals = usize::from(literal_lengths.symbol());
            let literals = read_number(
                literals,
                &LITERAL_LENGTH_STARTS,
                &LITERAL_LENGTH_BITS,
                &mut bits,
            )?;
            execute(Sequence {
                literals,
                offset: self.recent_offsets.resolve(offset, literals)?,
                length,
            })?;
        }
        Ok(bits.finish()?)
    }
}

impl Encoding {
    /// Determines the table of a block, and stores it in `table`. The lowest two bits of `mode` are
    /// the source of the table. Returns the bytes after the description of the table.
    fn read_table<'block>(
        &self,
        mode: u8,
        bytes: &'block [u8],
        table: &mut Option<StateTable>,
    ) -> Result<&'block [u8], Corrupt> {
        let (new, rest) = match mode & 3 {
            0 => {
                let counts = self.predefined_counts;
                let new = StateTable::from_counts(counts, self.predefined_accuracy)?;
                (new, bytes)
            }
            1 => {
                let (symbol, rest) = bytes.split_first().ok_or(Corrupt)?;
                (StateTable::of_symbol(*symbol), rest)
            }
            2 => StateTable::read(bytes, self.limits)?,
            // The table of an earlier block.
            _ => return Ok(bytes),
        };
        *table = Some(new);
        Ok(rest)
    }
}

/// The last three offsets, starting with the latest one. Sequences can refer to them.
#[derive(Clone, Copy, Debug)]
struct RecentOffsets([usize; 3]);

impl Default for RecentOffsets {
    fn default() -> Self {
        Self([1, 4, 8])
    }
}

impl RecentOffsets {
    /// Returns the offset for a number in a sequence. The numbers 1 to 3 refer to recent offsets.
    /// Without literals before the match, a repetition of the latest offset would only extend the
    /// previous match, so these numbers then have another meaning.
    fn resolve(&mut self, number: usize, literals: usize) -> Result<usize, Corrupt> {
        let [first, second, third] = self.0;
        let recent = number.saturating_add(usize::from(literals == 0));
        self.0 = match (number, recent) {
            (4.., _) => [number.saturating_sub(3), first, second],
            (_, 0 | 1) => [first, second, third],
            (_, 2) => [second, first, third],
            (_, 3) => [third, first, second],
            _ => [first.saturating_sub(1), first, second],
        };
        match self.0 {
            [0, ..] => Err(Corrupt),
            [offset, ..] => Ok(offset),
        }
    }
}

/// Reads the number of sequences. Returns the number and the bytes after it.
fn read_count(section: &[u8]) -> Result<(usize, &[u8]), Corrupt> {
    let (count, rest) = match section {
        [first @ 0..=127, rest @ ..] => (usize::from(*first), rest),
        [255, low, high, rest @ ..] => {
            let count = usize::from(u16::from_le_bytes([*low, *high]));
            (count.saturating_add(0x7f00), rest)
        }
        [first @ 128..=254, second, rest @ ..] => (
            usize::from(u16::from_be_bytes([first & 127, *second])),
            rest,
        ),
        _ => return Err(Corrupt),
    };
    Ok((count, rest))
}

/// Starts a decoder for a table. Fails if no block has defined the table.
fn start<'table>(
    table: Option<&'table StateTable>,
    bits: &mut BackwardBits<'_>,
) -> Result<StateDecoder<'table>, Corrupt> {
    table.ok_or(Corrupt)?.start(bits)
}

/// Reads the rest of an offset. The symbol is the number of bits after the highest one.
fn read_offset(symbol: u8, bits: &mut BackwardBits<'_>) -> Result<usize, Corrupt> {
    let highest = 1_usize.checked_shl(symbol.into());
    let highest = highest.filter(|_| usize::from(symbol) < OFFSETS.limits.symbols);
    let highest = highest.ok_or(Corrupt)?;
    Ok(highest | bits.read(symbol.into())?)
}

/// Reads the rest of a number whose symbol stands for a range.
fn read_number(
    symbol: usize,
    starts: &[usize],
    bit_counts: &[u8],
    bits: &mut BackwardBits<'_>,
) -> Result<usize, Corrupt> {
    let start = starts.get(symbol).ok_or(Corrupt)?;
    let bit_count = bit_counts.get(symbol).ok_or(Corrupt)?;
    let offset = bits.read(u32::from(*bit_count))?;
    Ok(start.saturating_add(offset))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ranges_of_numbers_have_no_gaps() {
        let check = |starts: &[usize], bit_counts: &[u8]| {
            assert_eq!(starts.len(), bit_counts.len());
            for (symbol, pair) in starts.windows(2).enumerate() {
                assert_eq!(pair[1] - pair[0], 1 << bit_counts[symbol], "{symbol}");
            }
        };
        check(&LITERAL_LENGTH_STARTS, &LITERAL_LENGTH_BITS);
        check(&MATCH_LENGTH_STARTS, &MATCH_LENGTH_BITS);
    }

    #[test]
    fn predefined_tables_are_complete() {
        for encoding in [LITERAL_LENGTHS, OFFSETS, MATCH_LENGTHS] {
            let counts = encoding.predefined_counts;
            StateTable::from_counts(counts, encoding.predefined_accuracy).unwrap();
        }
    }

    #[test]
    fn small_numbers_refer_to_recent_offsets() {
        let mut recent = RecentOffsets::default();
        for (number, literals, expected) in [
            (3, 1, [8, 1, 4]),
            (1, 1, [8, 1, 4]),
            (2, 1, [1, 8, 4]),
            (103, 1, [100, 1, 8]),
            (1, 0, [1, 100, 8]),
            (2, 0, [8, 1, 100]),
            (3, 0, [7, 8, 1]),
        ] {
            assert_eq!(recent.resolve(number, literals).unwrap(), expected[0]);
            assert_eq!(recent.0, expected);
        }
        let mut recent = RecentOffsets([1, 2, 3]);
        assert!(recent.resolve(3, 0).is_err(), "an offset of zero");
    }

    #[test]
    fn the_number_of_sequences_has_three_forms() {
        for (bytes, expected) in [
            (&[0, 9][..], 0),
            (&[127, 9], 127),
            (&[128, 200, 9], 200),
            (&[254, 255, 9], 0x7eff),
            (&[255, 1, 2, 9], 0x7f00 + 0x201),
        ] {
            assert_eq!(read_count(bytes).unwrap(), (expected, &[9][..]));
        }
        assert!(read_count(&[]).is_err());
        assert!(read_count(&[255, 1]).is_err());
    }
}
