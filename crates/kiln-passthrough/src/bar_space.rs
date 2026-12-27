//! The initial addresses of the BARs.
//!
//! The guest can move every BAR. The initial addresses only have to be valid, so that a guest which
//! trusts them, as Linux does, finds no conflict.

use std::collections::BTreeMap;

use kiln_bus::BusRange;
use kiln_pci::BarWidth;

/// The free addresses for the BARs of passed-through functions.
#[derive(Debug)]
pub struct BarSpace {
    /// The address range below 4 GiB.
    low: BusRange,
    /// The address range above the RAM, if there is one.
    high: Option<BusRange>,
    /// The sizes of the used ranges, by their starts.
    used: BTreeMap<u64, u64>,
}

impl BarSpace {
    /// Returns free address ranges: one below 4 GiB, and one above the RAM for 64-bit BARs.
    #[must_use]
    pub fn new(low: BusRange, high: Option<BusRange>) -> Self {
        Self {
            low,
            high,
            used: BTreeMap::new(),
        }
    }

    /// Takes a free range for a BAR of this size, a power of two, and returns its start, which is a
    /// multiple of the size. A 64-bit BAR is above the RAM if possible, and leaves the addresses
    /// below 4 GiB to the other BARs.
    pub(crate) fn take(&mut self, size: u64, width: BarWidth) -> Option<u64> {
        let high = self.high.filter(|_| width == BarWidth::Bits64);
        let start = high.and_then(|high| self.lowest_free(high, size));
        let start = start.or_else(|| self.lowest_free(self.low, size))?;
        self.used.insert(start, size);
        Some(start)
    }

    /// Returns the start of the lowest free range of this size in a window.
    fn lowest_free(&self, window: BusRange, size: u64) -> Option<u64> {
        let end = window.start.checked_add(window.size)?;
        let mut start = window.start.checked_next_multiple_of(size)?;
        for (used, length) in &self.used {
            if start.checked_add(size)? <= *used {
                break;
            }
            let behind = used.checked_add(*length)?;
            start = start.max(behind.checked_next_multiple_of(size)?);
        }
        (start.checked_add(size)? <= end).then_some(start)
    }

    /// Returns a range to the free ones.
    pub(crate) fn release(&mut self, start: u64) {
        self.used.remove(&start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The addresses below 4 GiB.
    const LOW: BusRange = BusRange {
        start: 0x1000,
        size: 0xf000,
    };

    #[test]
    fn ranges_are_aligned_and_do_not_overlap() {
        let mut space = BarSpace::new(LOW, None);
        let mut take = |size| space.take(size, BarWidth::Bits64);
        assert_eq!(take(0x1000), Some(0x1000));
        assert_eq!(take(0x4000), Some(0x4000));
        assert_eq!(take(0x2000), Some(0x2000));
        assert_eq!(take(0x8000), Some(0x8000));
        assert_eq!(take(0x1000), None);
        assert_eq!(take(0), None);
        assert_eq!(take(1 << 63), None);
        space.release(0x4000);
        assert_eq!(space.take(0x4000, BarWidth::Bits32), Some(0x4000));
    }

    #[test]
    fn only_64_bit_bars_are_above_the_ram() {
        let high = BusRange {
            start: 1 << 38,
            size: 1 << 38,
        };
        let mut space = BarSpace::new(LOW, Some(high));
        assert_eq!(space.take(1 << 37, BarWidth::Bits64), Some(1 << 38));
        assert_eq!(space.take(0x4000, BarWidth::Bits32), Some(0x4000));
        assert_eq!(space.take(1 << 37, BarWidth::Bits32), None);
        assert_eq!(space.take(1 << 37, BarWidth::Bits64), Some(3 << 37));
        // The space above the RAM is full.
        assert_eq!(space.take(0x8000, BarWidth::Bits64), Some(0x8000));
        space.release(1 << 38);
        assert_eq!(space.take(0x1000, BarWidth::Bits64), Some(1 << 38));
    }
}
