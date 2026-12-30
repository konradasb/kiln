//! The operations that a [`Ring`](super::Ring) executes, and their entries for `io_uring`.

use std::sync::Arc;

use io_uring::types::FsyncFlags;
use io_uring::{opcode, squeue};
use kiln_memory::{IoBuffers, MemoryError};
use kiln_overlay::MapPage;
use kiln_units::ByteSize;
use kiln_virtio::Buffers;
use zerocopy::IntoBytes;

use crate::disk_ring::DiskFile;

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

impl Clearing {
    /// Returns the mode of `fallocate`.
    pub(crate) fn mode(self) -> i32 {
        let mode = match self {
            Self::Deallocate => libc::FALLOC_FL_PUNCH_HOLE,
            Self::Keep => libc::FALLOC_FL_ZERO_RANGE,
        };
        mode | libc::FALLOC_FL_KEEP_SIZE
    }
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
    pub(super) fn entry(&self, list: &mut IoBuffers) -> Result<squeue::Entry, MemoryError> {
        list.clear();
        if let Self::Read { buffers, .. } | Self::Write { buffers, .. } = self {
            for part in buffers.parts() {
                list.push(part.address, part.size)?;
            }
        }
        let vectors = list.vectors();
        let count = u32::try_from(vectors.len()).unwrap_or(u32::MAX);
        Ok(match self {
            Self::Read { file, position, .. } => {
                let read = opcode::Readv::new(file.registered(), vectors.as_ptr(), count);
                read.offset(*position).build()
            }
            Self::Write {
                file,
                position,
                is_durable,
                ..
            } => {
                let flags = if *is_durable { libc::RWF_DSYNC } else { 0 };
                let write = opcode::Writev::new(file.registered(), vectors.as_ptr(), count);
                write.offset(*position).rw_flags(flags).build()
            }
            Self::WritePage {
                file,
                position,
                page,
            } => {
                let bytes = page.as_bytes();
                let size = u32::try_from(bytes.len()).unwrap_or(0);
                let write = opcode::Write::new(file.registered(), bytes.as_ptr(), size);
                write.offset(*position).build()
            }
            Self::Clear {
                file,
                position,
                size,
                clearing,
            } => {
                let clear = opcode::Fallocate::new(file.registered(), size.as_u64());
                clear.offset(*position).mode(clearing.mode()).build()
            }
            Self::Flush { file } => {
                let flush = opcode::Fsync::new(file.registered());
                flush.flags(FsyncFlags::DATASYNC).build()
            }
        })
    }
}
