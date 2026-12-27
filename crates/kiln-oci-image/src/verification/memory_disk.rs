//! A disk in memory that stores only blocks with content.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io;
use std::ops::Range;

use kiln_units::ByteSize;

use crate::DiskFile;

/// The size of a block.
pub(super) const BLOCK: usize = 4096;

/// A disk in memory.
#[derive(Debug, Default)]
pub struct MemoryDisk {
    /// The blocks that were written.
    blocks: RefCell<BTreeMap<u64, Box<[u8; BLOCK]>>>,
    /// The size in bytes.
    size: Cell<u64>,
}

impl MemoryDisk {
    /// Returns the size in bytes.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size.get()
    }

    /// Returns a block, or nothing if it contains only zeros.
    pub(super) fn block(&self, number: u64) -> Option<Box<[u8; BLOCK]>> {
        let blocks = self.blocks.borrow();
        blocks
            .get(&number)
            .filter(|block| block.iter().any(|byte| *byte != 0))
            .cloned()
    }

    /// Returns the bytes at a position in a block.
    pub(super) fn bytes(&self, position: u64, length: usize) -> Vec<u8> {
        let start = (position % BLOCK as u64) as usize;
        let block = self.block(position / BLOCK as u64);
        block.map_or(vec![0; length], |block| {
            block[start..start + length].to_vec()
        })
    }

    /// Returns the whole disk as a list of blocks with content.
    #[must_use]
    pub fn content(&self) -> Vec<(u64, Vec<u8>)> {
        let blocks = self.blocks.borrow();
        let written = blocks
            .keys()
            .filter_map(|number| Some((*number, self.block(*number)?.to_vec())));
        written.collect()
    }
}

impl DiskFile for MemoryDisk {
    fn write_all_at(&self, bytes: &[u8], position: u64) -> io::Result<()> {
        let mut blocks = self.blocks.borrow_mut();
        let mut rest = bytes;
        let mut position = position;
        while !rest.is_empty() {
            let start = (position % BLOCK as u64) as usize;
            let length = rest.len().min(BLOCK - start);
            let number = position / BLOCK as u64;
            let block = blocks.entry(number).or_insert_with(|| Box::new([0; BLOCK]));
            block[start..start + length].copy_from_slice(&rest[..length]);
            rest = &rest[length..];
            position += length as u64;
        }
        Ok(())
    }

    fn clear(&self, range: Range<u64>) -> io::Result<()> {
        assert!(range.start.is_multiple_of(BLOCK as u64) && range.end.is_multiple_of(BLOCK as u64));
        let blocks = range.start / BLOCK as u64..range.end / BLOCK as u64;
        self.blocks
            .borrow_mut()
            .retain(|number, _| !blocks.contains(number));
        Ok(())
    }

    fn set_size(&self, size: ByteSize) -> io::Result<()> {
        self.size.set(size.as_u64());
        Ok(())
    }
}
