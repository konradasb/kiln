//! Memory in blocks that are plugged and unplugged while the guest runs.
//!
//! The address range is reserved from the start. Unplugged blocks use no host memory, and neither
//! the guest nor its devices can access them.

use std::sync::atomic::{AtomicBool, Ordering};

use kiln_units::ByteSize;

use crate::RamRange;
use crate::written_pages::PAGE;

/// A hotplug range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PluggableRange {
    /// The addresses.
    pub range: RamRange,
    /// The block size: a power of two, and a multiple of the page size. The range consists of whole
    /// blocks.
    pub block_size: ByteSize,
}

impl PluggableRange {
    /// Returns whether the range is valid.
    pub(crate) fn is_valid(&self) -> bool {
        let Self { range, block_size } = self;
        block_size.as_u64().is_power_of_two()
            && block_size.is_multiple_of(PAGE)
            && range.size.is_multiple_of(*block_size)
            && range.start.is_aligned_to(*block_size)
    }
}

/// The state of the blocks in a range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Plugged {
    /// All blocks are plugged.
    Entirely,
    /// Some blocks are plugged.
    Partly,
    /// No block is plugged.
    Nowhere,
}

/// The plugged blocks of a hotplug range.
#[derive(Debug)]
pub(crate) struct PluggedBlocks {
    /// The number of bits for the offset within a block.
    offset_bits: u32,
    /// The state of each block. Relaxed ordering is sufficient: the guest waits for the response to
    /// its request, which provides the ordering.
    blocks: Vec<AtomicBool>,
}

impl PluggedBlocks {
    /// Returns the state of a range without plugged blocks.
    pub(crate) fn none_of(pluggable: &PluggableRange) -> Self {
        let offset_bits = pluggable.block_size.as_u64().trailing_zeros();
        let count = pluggable.range.size.as_u64() >> offset_bits;
        Self {
            offset_bits,
            blocks: (0..count).map(|_| AtomicBool::new(false)).collect(),
        }
    }

    /// Returns a copy with the current state, which later changes do not affect.
    pub(crate) fn frozen_copy(&self) -> Self {
        let blocks = self.blocks.iter();
        let blocks = blocks.map(|block| AtomicBool::new(block.load(Ordering::Relaxed)));
        Self {
            offset_bits: self.offset_bits,
            blocks: blocks.collect(),
        }
    }

    /// Returns the block size.
    pub(crate) fn block_size(&self) -> ByteSize {
        ByteSize::from_bytes(1 << self.offset_bits)
    }

    /// Returns whether all blocks that contain one of the `size` bytes at `offset` are plugged.
    pub(crate) fn has_all(&self, offset: usize, size: ByteSize) -> bool {
        self.blocks_of(offset, size)
            .is_some_and(|blocks| blocks.iter().all(|block| block.load(Ordering::Relaxed)))
    }

    /// Returns the state of the blocks from `offset` with a total of `size` bytes. Returns `None`
    /// if these are not whole blocks of the range.
    pub(crate) fn state_of(&self, offset: usize, size: ByteSize) -> Option<Plugged> {
        let blocks = self.whole_blocks(offset, size)?;
        let mut are_there = blocks.iter().map(|block| block.load(Ordering::Relaxed));
        let first = are_there.next()?;
        Some(match (are_there.all(|other| other == first), first) {
            (true, true) => Plugged::Entirely,
            (true, false) => Plugged::Nowhere,
            (false, _) => Plugged::Partly,
        })
    }

    /// Returns the offset and the size of each plugged block.
    pub(crate) fn there(&self) -> impl Iterator<Item = (ByteSize, ByteSize)> {
        let size = self.block_size();
        let numbered = (0_u64..).zip(&self.blocks);
        let there = numbered.filter(|(_, block)| block.load(Ordering::Relaxed));
        there.map(move |(number, _)| (ByteSize::from_bytes(number << self.offset_bits), size))
    }

    /// Plugs blocks. Returns `None` without an effect if these are not whole blocks of the range.
    pub(crate) fn plug(&self, offset: usize, size: ByteSize) -> Option<()> {
        for block in self.whole_blocks(offset, size)? {
            block.store(true, Ordering::Relaxed);
        }
        Some(())
    }

    /// Unplugs blocks. Returns `None` without an effect if these are not whole blocks of the range.
    pub(crate) fn unplug(&self, offset: usize, size: ByteSize) -> Option<()> {
        for block in self.whole_blocks(offset, size)? {
            block.store(false, Ordering::Relaxed);
        }
        Some(())
    }

    /// Returns the state of these blocks, if they are whole blocks of the range.
    fn whole_blocks(&self, offset: usize, size: ByteSize) -> Option<&[AtomicBool]> {
        let is_whole = |bytes: usize| bytes.trailing_zeros() >= self.offset_bits;
        let is_valid = size > ByteSize::ZERO && is_whole(offset) && is_whole(size.as_usize());
        is_valid.then(|| self.blocks_of(offset, size))?
    }

    /// Returns the state of the blocks that contain these bytes, if the range contains all of them.
    fn blocks_of(&self, offset: usize, size: ByteSize) -> Option<&[AtomicBool]> {
        let first = offset >> self.offset_bits;
        // An empty range is treated as a single byte.
        let last = offset.checked_add(size.as_usize().saturating_sub(1))? >> self.offset_bits;
        self.blocks.get(first..=last)
    }
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    use kiln_units::GuestAddress;

    use super::*;

    const BLOCK: usize = 2 << 20;

    #[test]
    fn a_range_is_present_if_all_its_blocks_are_plugged() {
        let blocks = PluggedBlocks::none_of(&PluggableRange {
            range: RamRange {
                start: GuestAddress::new(4 << 30),
                size: ByteSize::from_mib(8),
            },
            block_size: ByteSize::from_usize(BLOCK),
        });
        let two = ByteSize::from_bytes(2);
        assert!(!blocks.has_all(0, two));
        blocks.plug(BLOCK, ByteSize::from_mib(4)).unwrap();
        let expected = [
            (BLOCK - 1, false),
            (BLOCK, true),
            (2 * BLOCK - 1, true),
            (3 * BLOCK - 2, true),
            (3 * BLOCK - 1, false),
        ];
        for (offset, is_there) in expected {
            assert_eq!(blocks.has_all(offset, two), is_there, "{offset:#x}");
        }
        blocks.unplug(BLOCK, ByteSize::from_mib(2)).unwrap();
        assert!(!blocks.has_all(2 * BLOCK - 1, two));
        assert!(blocks.has_all(2 * BLOCK, two));
        let there: Vec<_> = blocks
            .there()
            .map(|(offset, _)| offset.as_usize())
            .collect();
        assert_eq!(there, [2 * BLOCK]);
        let state = |first: usize, size| {
            let size = ByteSize::from_usize(size * BLOCK);
            blocks.state_of(first * BLOCK, size)
        };
        assert_eq!(state(0, 2), Some(Plugged::Nowhere));
        assert_eq!(state(1, 2), Some(Plugged::Partly));
        assert_eq!(state(2, 1), Some(Plugged::Entirely));
        assert_eq!(state(3, 2), None);
        assert_eq!(state(3, 0), None);
        assert_eq!(blocks.state_of(0, ByteSize::from_mib(3)), None);
        assert_eq!(blocks.state_of(1 << 20, ByteSize::from_mib(2)), None);
        // There are no blocks beyond the end.
        assert!(blocks.plug(3 * BLOCK, ByteSize::from_mib(4)).is_none());
        assert!(!blocks.has_all(3 * BLOCK, two));
        assert!(!blocks.has_all(usize::MAX, two));
    }
}
