//! The content of a directory: blocks with entries that have a name and the number of an inode.

use kiln_crc32c::continue_crc32c;
use zerocopy::little_endian::{U16, U32};
use zerocopy::{Immutable, IntoBytes, Unaligned};

use super::directory_index::{self, LEAF_SIZE};
use super::{BLOCK_SIZE_USIZE, VolumeError};

/// The size of the end of a block, which contains the checksum.
const TAIL_SIZE: usize = 12;

/// The space for entries in a block.
pub(super) const CAPACITY: usize = BLOCK_SIZE_USIZE - TAIL_SIZE;

/// The size of the fixed part of an entry.
const HEADER_SIZE: usize = 8;

/// The size of the largest entry.
const MAX_ENTRY_SIZE: usize = 264;

/// The type of a file, which an entry repeats from the inode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FileType {
    /// A file.
    File,
    /// A directory.
    Directory,
    /// A character device.
    CharacterDevice,
    /// A block device.
    BlockDevice,
    /// A named pipe.
    Pipe,
    /// A symbolic link.
    SymbolicLink,
}

impl FileType {
    /// Returns the number of the type.
    fn number(self) -> u8 {
        match self {
            Self::File => 1,
            Self::Directory => 2,
            Self::CharacterDevice => 3,
            Self::BlockDevice => 4,
            Self::Pipe => 5,
            Self::SymbolicLink => 7,
        }
    }
}

/// The fixed part of an entry.
#[derive(Immutable, IntoBytes, Unaligned)]
#[repr(C)]
pub(super) struct Header {
    /// The number of the inode.
    inode: U32,
    /// The distance to the next entry.
    length: U16,
    /// The length of the name.
    name_length: u8,
    /// The type of the file.
    kind: u8,
}

impl Header {
    /// Returns the header of an entry with a size, which is at most that of a block.
    pub(super) fn new(inode: u32, size: usize, name_length: u8, kind: FileType) -> Self {
        Self {
            inode: U32::new(inode),
            length: length_field(size),
            name_length,
            kind: kind.number(),
        }
    }

    /// Returns the header of an unused entry.
    pub(super) fn unused(size: usize) -> Self {
        Self {
            inode: U32::ZERO,
            length: length_field(size),
            name_length: 0,
            kind: 0,
        }
    }
}

/// The end of a block. It looks like an unused entry to old kernels.
#[derive(Immutable, IntoBytes)]
#[repr(C)]
struct Tail {
    /// The number of an inode, which is zero.
    inode: U32,
    /// The size of this structure.
    length: U16,
    /// The length of a name, which is zero.
    name_length: u8,
    /// A type that no file has.
    kind: u8,
    /// The checksum of the block.
    checksum: U32,
}

/// Returns the size of the entry for a name with this length.
pub(super) fn entry_size(name_length: usize) -> usize {
    HEADER_SIZE.saturating_add(name_length).next_multiple_of(4)
}

/// Returns the size of all entries of a directory with names of these lengths.
pub(super) fn entries_size(name_lengths: impl Iterator<Item = usize>) -> usize {
    let own_entries = entry_size(1).saturating_add(entry_size(2));
    name_lengths
        .map(entry_size)
        .fold(own_entries, usize::saturating_add)
}

/// Returns the maximum number of blocks for a directory with entries of this size, with or without
/// an index.
pub(super) fn max_blocks(entries_size: usize) -> usize {
    if entries_size <= CAPACITY {
        return 1;
    }
    // Less than one entry is missing in a block, except in the last one.
    let blocks = entries_size.div_ceil(LEAF_SIZE.saturating_sub(MAX_ENTRY_SIZE));
    blocks.saturating_add(directory_index::block_count(blocks))
}

/// A writer of the blocks of a directory.
pub(super) struct DirectoryWriter<W> {
    /// The function that writes a block.
    write_block: W,
    /// The start of the checksums.
    seed: u32,
    /// The current block.
    block: Box<[u8; BLOCK_SIZE_USIZE]>,
    /// The end of the entries in the current block.
    end: usize,
    /// The start of the last entry in the current block.
    last: usize,
}

impl<W> DirectoryWriter<W>
where
    W: FnMut(&[u8; BLOCK_SIZE_USIZE]) -> Result<(), VolumeError>,
{
    /// Returns a writer that calls `write_block` for each block. `seed` is the start of the
    /// checksums.
    pub(super) fn new(seed: u32, write_block: W) -> Self {
        Self {
            write_block,
            seed,
            block: Box::new([0; BLOCK_SIZE_USIZE]),
            end: 0,
            last: 0,
        }
    }

    /// Adds an entry. The name has at most 255 bytes.
    pub(super) fn add(
        &mut self,
        name: &[u8],
        inode: u32,
        kind: FileType,
    ) -> Result<(), VolumeError> {
        let size = entry_size(name.len());
        if self.end.saturating_add(size) > CAPACITY {
            self.finish_block()?;
        }
        let name_length = name.len().try_into().unwrap_or(u8::MAX);
        let header = Header::new(inode, size, name_length, kind);
        let place = self.block.get_mut(self.end..).unwrap_or_default();
        if let Some((start, rest)) = place.split_at_mut_checked(HEADER_SIZE) {
            start.copy_from_slice(header.as_bytes());
            for (byte, value) in rest.iter_mut().zip(name) {
                *byte = *value;
            }
        }
        self.last = self.end;
        self.end = self.end.saturating_add(size);
        Ok(())
    }

    /// Extends the last entry to the end of the block, adds the checksum, and writes the block. The
    /// block must have an entry.
    pub(super) fn finish_block(&mut self) -> Result<(), VolumeError> {
        let length = length_field(CAPACITY.saturating_sub(self.last));
        let position = self.last.saturating_add(4);
        let field = self.block.get_mut(position..position.saturating_add(2));
        if let Some(field) = field {
            field.copy_from_slice(length.as_bytes());
        }
        if let Some((entries, end)) = self.block.split_last_chunk_mut::<TAIL_SIZE>() {
            *end = zerocopy::transmute!(Tail {
                inode: U32::ZERO,
                length: length_field(TAIL_SIZE),
                name_length: 0,
                kind: 0xde,
                checksum: U32::new(continue_crc32c(self.seed, entries)),
            });
        }
        (self.write_block)(&self.block)?;
        self.block.fill(0);
        (self.end, self.last) = (0, 0);
        Ok(())
    }
}

/// Returns the field for the length of an entry, which is at most the size of a block.
fn length_field(length: usize) -> U16 {
    U16::new(length.try_into().unwrap_or(u16::MAX))
}
