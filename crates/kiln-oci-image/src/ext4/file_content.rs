//! The content of a file as a sequence of blocks.
//!
//! The parts of a sparse file can start and end inside a block. The rest of such a block is zero.

use std::io::Read;
use std::ops::Range;

use super::disk_file::{BufferedWriter, DiskFile};
use super::{BLOCK_SIZE_U64, VolumeError};
use crate::tar::{Segment, SparseMap};

/// The content of a file that is being written.
pub(super) struct FileContent<'map, 'source, R> {
    /// The parts that are not complete. The first one can be written partly.
    segments: &'map [Segment],
    /// The source of the parts.
    source: &'source mut R,
}

impl<'map, 'source, R: Read> FileContent<'map, 'source, R> {
    /// Returns the content of a file of which nothing is written.
    pub(super) fn new(map: &'map SparseMap, source: &'source mut R) -> Self {
        Self {
            segments: map.segments(),
            source,
        }
    }

    /// Returns the next blocks that contain a part, up to the next hole. All blocks before them
    /// must be written.
    pub(super) fn next_blocks(&self) -> Option<Range<u32>> {
        let mut parts = self.segments.iter().map(|segment| {
            let end = segment.offset.saturating_add(segment.length);
            segment.offset / BLOCK_SIZE_U64..end.div_ceil(BLOCK_SIZE_U64)
        });
        let mut blocks = parts.next()?;
        for part in parts {
            if part.start > blocks.end {
                break;
            }
            blocks.end = part.end;
        }
        // The size of the file is limited to 2³² blocks.
        let start = u32::try_from(blocks.start).ok()?;
        Some(start..u32::try_from(blocks.end).ok()?)
    }

    /// Writes blocks to a position on the disk.
    pub(super) fn write_blocks(
        &mut self,
        writer: &mut BufferedWriter,
        disk: &impl DiskFile,
        blocks: Range<u32>,
        position: u64,
    ) -> Result<(), VolumeError> {
        let start = u64::from(blocks.start).saturating_mul(BLOCK_SIZE_U64);
        let end = u64::from(blocks.end).saturating_mul(BLOCK_SIZE_U64);
        let mut current = start;
        while current < end {
            let destination = position.saturating_add(current.saturating_sub(start));
            let segment = self.segments.first().filter(|part| part.offset < end);
            let segment_start = segment.map_or(end, |segment| segment.offset);
            if segment_start > current {
                let zeros = segment_start.saturating_sub(current);
                writer.write_zeros(disk, destination, zeros)?;
                current = segment_start;
                continue;
            }
            let segment_end =
                segment.map_or(end, |segment| segment.offset.saturating_add(segment.length));
            let next = segment_end.min(end);
            let count = next.saturating_sub(current);
            writer.write_from(disk, destination, count, self.source)?;
            current = next;
            if next == segment_end {
                self.segments = self.segments.split_first().map_or(&[], |(_, rest)| rest);
            }
        }
        Ok(())
    }
}
