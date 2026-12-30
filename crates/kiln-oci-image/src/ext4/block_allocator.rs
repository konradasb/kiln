//! Allocation of the blocks of a disk.
//!
//! The allocator works in ascending order and uses blocks that became free again only when the end
//! of the disk is reached. Files are therefore contiguous, and the disk consists of a used part and
//! an empty part.

use std::collections::BTreeMap;
use std::ops::Range;

use super::{MAX_EXTENT_LENGTH, VolumeError};

/// A contiguous range of blocks that contains a part of a file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Extent {
    /// The first block in the file.
    pub(crate) logical: u32,
    /// The first block on the disk.
    pub(crate) physical: u64,
    /// The number of blocks, from 1 to [`MAX_EXTENT_LENGTH`].
    pub(crate) length: u16,
}

impl Extent {
    /// Returns the extent for blocks on the disk. Returns nothing if there are too many or none.
    pub(super) fn new(logical: u32, blocks: &Range<u64>) -> Option<Self> {
        let length = u16::try_from(blocks.end.checked_sub(blocks.start)?).ok()?;
        (1..=MAX_EXTENT_LENGTH).contains(&length).then_some(Self {
            logical,
            physical: blocks.start,
            length,
        })
    }

    /// Returns the blocks on the disk.
    pub(crate) fn blocks(&self) -> Range<u64> {
        self.physical..self.physical.saturating_add(self.length.into())
    }
}

/// The free blocks of a disk.
#[derive(Clone, Debug)]
pub(super) struct BlockAllocator {
    /// The free ranges: the end of each, by its start. Adjacent ranges are combined.
    free: BTreeMap<u64, u64>,
    /// The position from which the next free block is searched.
    next: u64,
    /// The end of the last block that was ever allocated.
    used_end: u64,
}

impl BlockAllocator {
    /// Returns an allocator for a disk with this number of blocks.
    pub(super) fn new(size: u64) -> Self {
        Self {
            free: BTreeMap::from([(0, size)]),
            next: 0,
            used_end: 0,
        }
    }

    /// Returns the end of the last block that was ever allocated. All blocks after it are free, and
    /// were never written.
    pub(super) fn used_end(&self) -> u64 {
        self.used_end
    }

    /// Returns the number of free blocks.
    pub(super) fn free_blocks(&self) -> u64 {
        let ranges = self.free_ranges();
        ranges.fold(0, |sum, range| {
            sum.saturating_add(range.end.saturating_sub(range.start))
        })
    }

    /// Returns the free ranges in ascending order.
    pub(super) fn free_ranges(&self) -> impl Iterator<Item = Range<u64>> {
        self.free.iter().map(|(start, end)| *start..*end)
    }

    /// Allocates up to `count` contiguous blocks, at least one.
    pub(super) fn allocate(&mut self, count: u64) -> Result<Range<u64>, VolumeError> {
        let count = count.clamp(1, MAX_EXTENT_LENGTH.into());
        let range = self
            .find(1)
            .or_else(|| {
                self.next = 0;
                self.find(1)
            })
            .ok_or(VolumeError::Full)?;
        let end = range.end.min(range.start.saturating_add(count));
        self.take(range.start..end);
        Ok(range.start..end)
    }

    /// Allocates exactly `count` contiguous blocks.
    pub(super) fn allocate_contiguous(&mut self, count: u64) -> Result<Range<u64>, VolumeError> {
        let next = self.next;
        let range = self.find(count).or_else(|| {
            self.next = 0;
            self.find(count)
        });
        let range = range.ok_or(VolumeError::Full)?;
        // The range has at least this size.
        let range = range.start..range.start.saturating_add(count);
        self.take(range.clone());
        // Smaller ranges before this one remain usable for files.
        self.next = next;
        Ok(range)
    }

    /// Finds the first range after the last allocation that has at least `count` blocks.
    fn find(&self, count: u64) -> Option<Range<u64>> {
        let containing = self.free.range(..self.next).next_back();
        let containing = containing.map(|(_, end)| self.next..*end);
        let later = self.free.range(self.next..);
        let later = later.map(|(start, end)| *start..*end);
        containing
            .into_iter()
            .chain(later)
            .find(|range| range.end.saturating_sub(range.start) >= count.max(1))
    }

    /// Marks blocks as used, and continues the search after them.
    fn take(&mut self, blocks: Range<u64>) {
        self.reserve(&blocks);
        self.next = blocks.end;
        self.used_end = self.used_end.max(blocks.end);
    }

    /// Marks blocks at a fixed position as used. Those that are not free are ignored.
    pub(super) fn reserve(&mut self, blocks: &Range<u64>) {
        let first = self.free.range(..=blocks.start).next_back();
        let start = first.map_or(blocks.start, |(start, _)| *start);
        let overlapping: Vec<_> = self
            .free
            .range(start..blocks.end.max(start))
            .map(|(start, end)| *start..*end)
            .filter(|range| range.end > blocks.start)
            .collect();
        for range in overlapping {
            self.free.remove(&range.start);
            if range.start < blocks.start {
                self.free.insert(range.start, blocks.start);
            }
            if range.end > blocks.end {
                self.free.insert(blocks.end, range.end);
            }
        }
    }

    /// Marks used blocks as free again.
    pub(super) fn release(&mut self, blocks: Range<u64>) {
        if blocks.is_empty() {
            return;
        }
        let previous = self.free.range(..blocks.start).next_back();
        let previous = previous.filter(|(_, end)| **end == blocks.start);
        let start = previous.map_or(blocks.start, |(start, _)| *start);
        let end = self.free.remove(&blocks.end).unwrap_or(blocks.end);
        self.free.insert(start, end);
    }

    /// Removes all blocks after the end of the disk.
    pub(super) fn truncate(&mut self, size: u64) {
        let _ = self.free.split_off(&size);
        if let Some((_, end)) = self.free.iter_mut().next_back() {
            *end = size.min(*end);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use proptest::prelude::*;

    use super::*;

    /// A use of the allocator.
    #[derive(Clone, Debug)]
    enum Operation {
        Allocate(u64),
        AllocateContiguous(u64),
        Release(usize),
    }

    fn operation() -> impl Strategy<Value = Operation> {
        prop_oneof![
            (1..20_u64).prop_map(Operation::Allocate),
            (1..20_u64).prop_map(Operation::AllocateContiguous),
            any::<usize>().prop_map(Operation::Release),
        ]
    }

    proptest! {
        #[test]
        fn every_block_is_free_or_belongs_to_one_range(
            operations in prop::collection::vec(operation(), 0..60),
        ) {
            const SIZE: u64 = 200;
            let mut allocator = BlockAllocator::new(SIZE);
            let mut free: BTreeSet<u64> = (0..SIZE).collect();
            let mut used: Vec<Range<u64>> = Vec::new();
            for operation in operations {
                let result = match operation {
                    Operation::Allocate(count) => allocator.allocate(count),
                    Operation::AllocateContiguous(count) => {
                        let result = allocator.allocate_contiguous(count);
                        if let Ok(range) = &result {
                            prop_assert_eq!(range.end - range.start, count);
                        }
                        result
                    }
                    Operation::Release(index) if !used.is_empty() => {
                        let range = used.swap_remove(index % used.len());
                        free.extend(range.clone());
                        allocator.release(range);
                        continue;
                    }
                    Operation::Release(_) => continue,
                };
                match result {
                    Ok(range) => {
                        prop_assert!(!range.is_empty());
                        for block in range.clone() {
                            prop_assert!(free.remove(&block));
                        }
                        used.push(range);
                    }
                    Err(_) if matches!(operation, Operation::Allocate(_)) => {
                        prop_assert!(free.is_empty());
                    }
                    Err(_) => {}
                }
                let listed: BTreeSet<u64> = allocator.free_ranges().flatten().collect();
                prop_assert_eq!(&listed, &free);
            }
        }
    }

    #[test]
    fn released_blocks_are_used_only_at_the_end_of_the_disk() {
        let mut allocator = BlockAllocator::new(10);
        assert_eq!(allocator.allocate(4).unwrap(), 0..4);
        allocator.release(0..4);
        assert_eq!(allocator.allocate(4).unwrap(), 4..8);
        assert_eq!(allocator.allocate(4).unwrap(), 8..10);
        assert_eq!(allocator.allocate(9).unwrap(), 0..4);
        allocator.allocate(1).unwrap_err();
    }

    #[test]
    fn blocks_after_the_end_are_removed() {
        let mut allocator = BlockAllocator::new(100);
        allocator.reserve(&(10..20));
        allocator.truncate(50);
        assert_eq!(allocator.free_ranges().collect::<Vec<_>>(), [0..10, 20..50]);
    }
}
