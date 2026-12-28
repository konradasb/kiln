//! Writer of ext4 filesystems.
//!
//! [`Volume`] writes the content of files as it arrives, and everything else at the end. The kernel
//! of a guest and `e2fsck` find an ordinary filesystem with a journal and checksums.

mod attributes;
mod bitmap;
mod block_allocator;
mod directory;
mod directory_index;
mod disk_file;
mod extent_tree;
mod file_content;
mod geometry;
mod group_descriptor;
mod inode;
mod inode_numbering;
mod journal;
mod metadata;
mod name_hash;
mod superblock;

use std::io::{self, Read};

use kiln_units::ByteSize;
use thiserror::Error;

pub use attributes::AttributeError;
pub(crate) use attributes::EncodedAttributes;
pub(crate) use block_allocator::Extent;
pub use disk_file::DiskFile;
pub(crate) use inode::DeviceNumber;
pub use inode::DeviceNumberError;

use crate::digest::Digest;
use crate::file_tree::FileTree;
use crate::tar::SparseMap;
use block_allocator::BlockAllocator;
use disk_file::BufferedWriter;
use file_content::FileContent;

/// The size of a block, in bytes.
const BLOCK_SIZE: u32 = 4096;

/// The size of a block, for positions.
const BLOCK_SIZE_U64: u64 = 4096;

/// The size of a block, for memory.
const BLOCK_SIZE_USIZE: usize = 4096;

/// The size of an inode, in bytes.
const INODE_SIZE: u32 = 256;

/// The maximum number of blocks in an extent.
const MAX_EXTENT_LENGTH: u16 = 1 << 15;

/// The maximum size of a file, in bytes. The number of a block in a file has 32 bits.
const MAX_FILE_SIZE: u64 = ((1 << 32) - 1) * BLOCK_SIZE_U64;

/// The maximum number of names of a file.
pub(crate) const MAX_LINKS: u32 = 65_000;

/// The settings of a disk.
#[derive(Clone, Copy, Debug)]
pub struct DiskSettings {
    /// The space that is free for the guest. The disk is larger by its content and the structures
    /// of the filesystem.
    pub free_space: ByteSize,
    /// The maximum size of the disk.
    pub max_size: ByteSize,
}

impl Default for DiskSettings {
    fn default() -> Self {
        Self {
            free_space: ByteSize::from_gib(8),
            max_size: ByteSize::from_gib(1024),
        }
    }
}

/// The properties of a complete disk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiskSummary {
    /// The size of the disk.
    pub size: ByteSize,
    /// The space that files and directories occupy, without the structures of the filesystem.
    pub used: ByteSize,
    /// The number of files, including directories and symbolic links.
    pub files: u32,
}

/// The disk cannot be written.
#[derive(Debug, Error)]
pub enum VolumeError {
    /// The source of a file fails, or has less data than expected.
    #[error(transparent)]
    Source(io::Error),
    /// The file with the disk cannot be written.
    #[error("cannot write the disk: {0}")]
    Disk(io::Error),
    /// The content is larger than the maximum size of a disk.
    #[error("the content is larger than the maximum size of a disk")]
    Full,
    /// A file is larger than ext4 supports.
    #[error("the file has more than {MAX_FILE_SIZE} bytes")]
    FileSize,
}

/// A filesystem that is being written.
#[derive(Debug)]
pub(crate) struct Volume<'disk, D> {
    /// The destination.
    disk: &'disk D,
    /// The settings.
    settings: DiskSettings,
    /// The buffer for the content of files.
    writer: BufferedWriter,
    /// The free blocks.
    allocator: BlockAllocator,
}

impl<'disk, D: DiskFile> Volume<'disk, D> {
    /// Starts a filesystem on an empty disk.
    pub(crate) fn new(disk: &'disk D, settings: DiskSettings) -> Self {
        let max_groups = geometry::max_groups(&settings);
        let max_blocks = geometry::blocks_of(max_groups).start;
        let mut allocator = BlockAllocator::new(max_blocks);
        // The number of descriptors depends on the size of the disk, which is not known yet.
        for group in geometry::backup_groups(max_groups) {
            allocator.reserve(&geometry::backup_blocks(group, max_groups));
        }
        Self {
            disk,
            settings,
            writer: BufferedWriter::new(),
            allocator,
        }
    }

    /// Writes a file, whose parts come from `source`. Returns the location of its content.
    ///
    /// # Errors
    ///
    /// Fails if the source or the disk fails, or if there is no space.
    pub(crate) fn write_file(
        &mut self,
        map: &SparseMap,
        source: &mut impl Read,
    ) -> Result<Vec<Extent>, VolumeError> {
        if map.size() > MAX_FILE_SIZE {
            return Err(VolumeError::FileSize);
        }
        let mut extents = Vec::new();
        let mut content = FileContent::new(map, source);
        while let Some(blocks) = content.next_blocks() {
            let mut start = blocks.start;
            while start < blocks.end {
                let physical = self
                    .allocator
                    .allocate(blocks.end.saturating_sub(start).into())?;
                let extent = Extent::new(start, &physical).ok_or(VolumeError::FileSize)?;
                extents.push(extent);
                let end = start.saturating_add(extent.length.into());
                let position = physical.start.saturating_mul(BLOCK_SIZE_U64);
                content.write_blocks(&mut self.writer, self.disk, start..end, position)?;
                start = end;
            }
        }
        Ok(extents)
    }

    /// Releases the blocks of a removed file.
    pub(crate) fn release(&mut self, extents: &[Extent]) {
        for extent in extents {
            self.allocator.release(extent.blocks());
        }
    }

    /// Writes the directories and all other structures. The disk is then complete, but not
    /// necessarily durable. `identity` determines the UUID of the filesystem.
    ///
    /// # Errors
    ///
    /// Fails if the disk fails, or if there is no space.
    pub(crate) fn finish(
        mut self,
        tree: &FileTree,
        identity: &Digest,
    ) -> Result<DiskSummary, VolumeError> {
        self.writer.flush(self.disk)?;
        // Removed files have left their content in some of the free blocks.
        let used_end = self.allocator.used_end();
        for range in self.allocator.free_ranges() {
            let start = range.start.saturating_mul(BLOCK_SIZE_U64);
            let end = range.end.min(used_end).saturating_mul(BLOCK_SIZE_U64);
            if start < end {
                self.disk.clear(start..end).map_err(VolumeError::Disk)?;
            }
        }
        metadata::write(self, tree, identity)
    }
}
