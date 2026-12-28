//! Tables of finite state entropy (FSE), a compression method for symbols with known frequencies.
//!
//! The decoder is always in one of the states of a table. Each state has a symbol, and determines
//! how many bits the decoder reads to find the next state. Frequent symbols have more states, which
//! need fewer bits.

use kiln_units::ByteSize;

use super::bits::{BackwardBits, ForwardBits};
use crate::error::Corrupt;

/// The limits of a table, which depend on its purpose.
#[derive(Clone, Copy, Debug)]
pub(super) struct Limits {
    /// The maximum binary logarithm of the number of states. It is at most 9.
    pub(super) accuracy: u32,
    /// The number of different symbols. It is at most 256.
    pub(super) symbols: usize,
}

/// A state of the decoder.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct State {
    /// The symbol.
    symbol: u8,
    /// The number of bits to read for the next state.
    bit_count: u8,
    /// The position of the next state if all these bits are zero.
    base: u16,
}

/// A table of states.
#[derive(Clone, Debug, Default)]
pub(super) struct StateTable {
    /// The binary logarithm of the number of states.
    accuracy: u32,
    /// The states.
    states: Vec<State>,
}

/// A decoder with its current state.
#[derive(Clone, Copy, Debug)]
pub(super) struct StateDecoder<'table> {
    /// The table.
    table: &'table StateTable,
    /// The current state.
    state: State,
}

impl StateTable {
    /// Returns the table with a single symbol, which needs no bits.
    pub(super) fn of_symbol(symbol: u8) -> Self {
        let state = State {
            symbol,
            ..State::default()
        };
        Self {
            accuracy: 0,
            states: vec![state],
        }
    }

    /// Reads the description of a table. Returns the table and the bytes after its description.
    pub(super) fn read(bytes: &[u8], limits: Limits) -> Result<(Self, &[u8]), Corrupt> {
        let mut bits = ForwardBits::new(bytes);
        let accuracy = bits.peek(4).saturating_add(5);
        bits.skip(4);
        if accuracy > limits.accuracy {
            return Err(Corrupt);
        }
        let mut counts = Vec::with_capacity(limits.symbols);
        let mut left = 1_u32.checked_shl(accuracy).unwrap_or(0);
        while left > 0 {
            if counts.len() >= limits.symbols {
                return Err(Corrupt);
            }
            let count = read_count(&mut bits, left);
            // A symbol with the count -1 has one state.
            let states = u32::from(count.unsigned_abs());
            left = left.checked_sub(states).ok_or(Corrupt)?;
            counts.push(count);
            if count == 0 {
                skip_absent_symbols(&mut bits, &mut counts, limits)?;
            }
        }
        Ok((Self::from_counts(&counts, accuracy)?, bits.rest()?))
    }

    /// Creates a table from the number of states of each symbol. The sum of the numbers must be the
    /// number of states. The number -1 stands for a symbol with a single state, from which the next
    /// state can be any other.
    pub(super) fn from_counts(counts: &[i16], accuracy: u32) -> Result<Self, Corrupt> {
        let size = 1_usize.checked_shl(accuracy).unwrap_or(0);
        let mut states = vec![State::default(); size];
        let symbols = || (0..=u8::MAX).zip(counts);
        // Rare symbols are at the end.
        let mut end = size;
        for (symbol, _) in symbols().filter(|(_, count)| **count < 0) {
            end = end.checked_sub(1).ok_or(Corrupt)?;
            let state = states.get_mut(end).ok_or(Corrupt)?;
            state.symbol = symbol;
        }
        // The other symbols are spread over the rest. The step is odd, so the loop visits each
        // position once.
        let step = (size >> 1).saturating_add(size >> 3).saturating_add(3);
        let mask = size.saturating_sub(1);
        let positions = (0..size).scan(0_usize, |next, _| {
            let position = *next;
            *next = next.wrapping_add(step) & mask;
            Some(position)
        });
        let mut positions = positions.filter(|position| *position < end);
        for (symbol, count) in symbols() {
            for _ in 0..*count {
                let position = positions.next().ok_or(Corrupt)?;
                let state = states.get_mut(position).ok_or(Corrupt)?;
                state.symbol = symbol;
            }
        }
        if positions.next().is_some() {
            return Err(Corrupt);
        }
        let mut table = Self { accuracy, states };
        table.link(counts)?;
        Ok(table)
    }

    /// Sets the next states. The states of a symbol divide the table into ranges, whose sizes are
    /// powers of two.
    fn link(&mut self, counts: &[i16]) -> Result<(), Corrupt> {
        let mut next: Vec<u32> = counts
            .iter()
            .map(|count| u32::from(count.unsigned_abs()))
            .collect();
        for state in &mut self.states {
            let next = next.get_mut(usize::from(state.symbol));
            let next = next.ok_or(Corrupt)?;
            let used = next.checked_ilog2().ok_or(Corrupt)?;
            let bit_count = self.accuracy.checked_sub(used);
            let bit_count = bit_count.ok_or(Corrupt)?;
            let size = 1_u32.checked_shl(self.accuracy).unwrap_or(0);
            let base = next.checked_shl(bit_count).unwrap_or(0);
            let base = base.checked_sub(size).ok_or(Corrupt)?;
            state.bit_count = u8::try_from(bit_count).map_err(|_| Corrupt)?;
            state.base = u16::try_from(base).map_err(|_| Corrupt)?;
            *next = next.saturating_add(1);
        }
        Ok(())
    }

    /// Starts a decoder with a state from the stream.
    pub(super) fn start(&self, bits: &mut BackwardBits<'_>) -> Result<StateDecoder<'_>, Corrupt> {
        bits.refill();
        let position = bits.read(self.accuracy)?;
        let state = self.states.get(position).ok_or(Corrupt)?;
        Ok(StateDecoder {
            table: self,
            state: *state,
        })
    }
}

impl StateDecoder<'_> {
    /// Returns the symbol of the current state.
    #[inline]
    pub(super) fn symbol(&self) -> u8 {
        self.state.symbol
    }

    /// Changes to the next state. Fails if the buffer of the stream has too few bits. At most 9
    /// bits are necessary.
    #[inline]
    pub(super) fn advance(&mut self, bits: &mut BackwardBits<'_>) -> Result<(), Corrupt> {
        let offset = bits.read(self.state.bit_count.into())?;
        let position = usize::from(self.state.base).saturating_add(offset);
        let state = self.table.states.get(position);
        self.state = *state.ok_or(Corrupt)?;
        Ok(())
    }
}

/// Reads the number of states of a symbol. `left` is the number of states without a symbol, so the
/// result is between -1 and `left`. Small values need one bit less if the number of possible values
/// is not a power of two.
fn read_count(bits: &mut ForwardBits<'_>, left: u32) -> i16 {
    let maximum = left.saturating_add(1);
    let long = u32::BITS.saturating_sub(maximum.leading_zeros());
    let short = long.saturating_sub(1);
    let half = 1_u32.checked_shl(short).unwrap_or(0);
    // The number of values with the short form.
    let short_values = half
        .saturating_mul(2)
        .saturating_sub(1)
        .saturating_sub(maximum);
    let value = bits.peek(long);
    let low = value & half.saturating_sub(1);
    let value = if low < short_values {
        bits.skip(short);
        low
    } else {
        bits.skip(long);
        if value < half {
            value
        } else {
            value.saturating_sub(short_values)
        }
    };
    // The accuracy is at most 9, so the value is small.
    i16::try_from(value).unwrap_or(i16::MAX).saturating_sub(1)
}

/// Reads the number of absent symbols after an absent symbol, in groups of up to three.
fn skip_absent_symbols(
    bits: &mut ForwardBits<'_>,
    counts: &mut Vec<i16>,
    limits: Limits,
) -> Result<(), Corrupt> {
    loop {
        let absent = bits.peek(2);
        bits.skip(2);
        let absent = ByteSize::from_bytes(absent.into()).as_usize();
        let length = counts.len().saturating_add(absent);
        if length > limits.symbols {
            return Err(Corrupt);
        }
        counts.resize(length, 0);
        if absent < 3 {
            return Ok(());
        }
    }
}
