//! A bounded cache of decoded blocks.

use std::collections::VecDeque;
use std::io;

use crate::ImageMap;
use crate::block::{Block, BlockError};

/// The maximum size of the cached content, unless a single block is larger. It holds 32 clusters of
/// 64 KiB, so a guest can read several files at the same time without a second decompression.
const MAX_SIZE: usize = 2 << 20;

/// The blocks that were decoded last.
#[derive(Debug, Default)]
pub struct BlockCache {
    /// The index and the content of each block. The one that was used last is the first.
    blocks: VecDeque<(usize, Vec<u8>)>,
    /// The buffer for the stored form of a block.
    stored: Vec<u8>,
}

impl BlockCache {
    /// Returns whether the cache contains the block with this index.
    #[must_use]
    pub fn contains(&self, index: usize) -> bool {
        self.blocks.iter().any(|(other, _)| *other == index)
    }

    /// Returns the content of the block with this index. If the cache does not contain it, `read`
    /// must fill a buffer with the stored form of the block.
    ///
    /// # Errors
    ///
    /// Fails if `read` fails, or if the stored form is invalid.
    pub fn content(
        &mut self,
        map: &ImageMap,
        index: usize,
        read: impl FnOnce(&Block, &mut [u8]) -> io::Result<()>,
    ) -> Result<&[u8], BlockError> {
        let position = self.blocks.iter().position(|(other, _)| *other == index);
        let entry = match position.and_then(|position| self.blocks.remove(position)) {
            Some(entry) => entry,
            None => (index, self.decode(map, index, read)?),
        };
        self.blocks.push_front(entry);
        Ok(self
            .blocks
            .front()
            .map_or(&[], |(_, content)| content.as_slice()))
    }

    /// Reads and decodes a block, in the memory of the oldest blocks if the cache is full.
    fn decode(
        &mut self,
        map: &ImageMap,
        index: usize,
        read: impl FnOnce(&Block, &mut [u8]) -> io::Result<()>,
    ) -> Result<Vec<u8>, BlockError> {
        let block = map.block(index).ok_or(BlockError::Invalid { sector: 0 })?;
        self.stored.resize(block.stored_size(), 0);
        read(block, &mut self.stored).map_err(|source| BlockError::Read {
            sector: block.first_sector,
            source,
        })?;
        let mut content = self.make_room(block.content_size());
        content.resize(block.content_size(), 0);
        block.decode(&self.stored, &mut content)?;
        Ok(content)
    }

    /// Removes the oldest blocks until another one with this size fits. Returns the memory of the
    /// last one that was removed, for the new block.
    fn make_room(&mut self, size: usize) -> Vec<u8> {
        let mut used = size;
        for (_, content) in &self.blocks {
            used = used.saturating_add(content.len());
        }
        let mut free = Vec::new();
        while used > MAX_SIZE
            && let Some((_, content)) = self.blocks.pop_back()
        {
            used = used.saturating_sub(content.len());
            free = content;
        }
        free
    }
}
