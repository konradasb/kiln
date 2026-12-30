//! The operations that a [`Ring`](super::Ring) executes, and their entries for the kernel.

use std::sync::Arc;

use kiln_memory::{IoBuffers, MemoryError};
use kiln_overlay::MapPage;
use kiln_units::ByteSize;
use kiln_virtio::Buffers;
use zerocopy::IntoBytes;

use crate::disk_file::DiskFile;
use crate::system::rings::Entry;

/// An operation for the kernel.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Operation<'request> {
    /// Reads from a file.
    Read {
        /// The file.
        file: DiskFile,
        /// The position in the file.
        position: u64,
        /// The destination.
        buffers: Buffers<'request>,
    },
    /// Writes to a file.
    Write {
        /// The file.
        file: DiskFile,
        /// The position in the file.
        position: u64,
        /// The source.
        buffers: Buffers<'request>,
        /// Whether the data must be durable at completion.
        is_durable: bool,
    },
    /// Writes a page of an overlay's map.
    WritePage {
        /// The overlay.
        file: DiskFile,
        /// The position in the file.
        position: u64,
        /// The page. Shared ownership prevents changes while the kernel uses it.
        page: &'request Arc<MapPage>,
    },
    /// Replaces a range of a file with zeros.
    Clear {
        /// The file.
        file: DiskFile,
        /// The position in the file.
        position: u64,
        /// The size of the range.
        size: ByteSize,
        /// The effect on the storage.
        clearing: Clearing,
    },
    /// Syncs a file.
    Flush {
        /// The file.
        file: DiskFile,
    },
}

/// The effect of [`Operation::Clear`] on the storage of the range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Clearing {
    /// The range becomes a hole.
    Deallocate,
    /// The range keeps its storage.
    Keep,
}

impl Operation<'_> {
    /// Returns the file of the operation.
    pub(crate) fn file(&self) -> DiskFile {
        match self {
            Self::Read { file, .. }
            | Self::Write { file, .. }
            | Self::WritePage { file, .. }
            | Self::Clear { file, .. }
            | Self::Flush { file } => *file,
        }
    }

    /// Returns the submission queue entry of the operation. It contains the address of the page, or
    /// the address of the vectors of `list`, which are filled with the buffers of the operation.
    ///
    /// # Errors
    ///
    /// Fails if a buffer is not in RAM.
    pub(super) fn entry(&self, list: &mut IoBuffers) -> Result<Entry, MemoryError> {
        list.clear();
        if let Self::Read { buffers, .. } | Self::Write { buffers, .. } = self {
            for part in buffers.parts() {
                list.push(part.address, part.size)?;
            }
        }
        let vectors = list.vectors();
        Ok(match self {
            Self::Read { file, position, .. } => Entry::read(*file, vectors, *position),
            Self::Write {
                file,
                position,
                is_durable,
                ..
            } => Entry::write(*file, vectors, *position, *is_durable),
            Self::WritePage {
                file,
                position,
                page,
            } => Entry::write_page(*file, page.as_bytes(), *position),
            Self::Clear {
                file,
                position,
                size,
                clearing,
            } => Entry::clear(*file, *position, *size, *clearing),
            Self::Flush { file } => Entry::sync(*file),
        })
    }
}
