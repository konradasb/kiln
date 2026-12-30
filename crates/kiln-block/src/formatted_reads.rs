//! The reads of a queue from an image that is not raw.

use std::io::{self, ErrorKind, IoSliceMut};
use std::sync::Arc;

use kiln_image_formats::{BlockCache, BlockError, ImageMap, Place, SECTOR_SIZE};
use kiln_memory::GuestMemory;
use kiln_units::ByteSize;
use kiln_virtio::QueueError;
use rustix::io::{Errno, preadv};

use crate::disk_file::DiskFile;
use crate::request::{Located, Request};
use crate::storage::Storage;

/// Redirects the reads of a queue to the positions of their data in the files of the image.
pub(crate) struct FormattedReads {
    /// The disk with the image.
    storage: Arc<Storage>,
    /// The blocks that were decoded last. Each queue has its own cache, so that queues in different
    /// threads do not wait for each other.
    cache: BlockCache,
}

/// The next action for a read from the image.
pub(crate) enum Redirected {
    /// The next part of the read is where [`Located`] says.
    To(Located),
    /// The worker has completed a part of the read, and the location of the next is unknown.
    Advanced,
    /// The next part cannot be read.
    Failed,
}

impl FormattedReads {
    /// Returns the state for a queue of a disk, if the image is not raw.
    pub(crate) fn new(storage: &Arc<Storage>) -> Option<Self> {
        storage.disk.formatted()?;
        Some(Self {
            storage: Arc::clone(storage),
            cache: BlockCache::default(),
        })
    }

    /// Redirects the located part of a request, if it is a read from the image. The worker itself
    /// writes zeros and decoded data to the guest, as long as `bytes_left` permits.
    ///
    /// # Errors
    ///
    /// Fails if a buffer is not in RAM.
    pub(crate) fn redirect(
        &mut self,
        request: &mut Request,
        memory: &GuestMemory,
        bytes_left: &mut ByteSize,
    ) -> Result<Redirected, QueueError> {
        let disk = &self.storage.disk;
        let (Some(positions), Some((image, first_index))) =
            (request.base_positions(), disk.formatted())
        else {
            return Ok(Redirected::To(Located::InFile));
        };
        let sector = positions.start / SECTOR_SIZE;
        // A short read of the kernel can end within a sector.
        let offset = positions.start % SECTOR_SIZE;
        let run = image.map().run(sector..positions.end.div_ceil(SECTOR_SIZE));
        let end = run.end.saturating_mul(SECTOR_SIZE).min(positions.end);
        let size = ByteSize::from_bytes(end.saturating_sub(positions.start));
        let index = match run.place {
            Place::File { file, position } => {
                let file = match file.checked_sub(1) {
                    None => DiskFile::Base,
                    Some(number) => DiskFile::Referenced(first_index.saturating_add(number)),
                };
                request.redirect(file, position.saturating_add(offset), size);
                return Ok(Redirected::To(Located::InFile));
            }
            Place::Zeros => {
                let size = size.min(*bytes_left);
                if size == ByteSize::ZERO {
                    return Ok(Redirected::To(Located::Postponed));
                }
                spend(bytes_left, size);
                return request.clear_next(memory, size).map(after);
            }
            Place::Block(index) => index,
        };
        let Some(block) = image.map().block(index) else {
            return Ok(Redirected::Failed);
        };
        let cost = if self.cache.contains(index) {
            size
        } else {
            size.max(ByteSize::from_usize(block.content_size()))
        };
        // The limit of a turn is larger than a block.
        if cost > *bytes_left {
            return Ok(Redirected::To(Located::Postponed));
        }
        spend(bytes_left, cost);
        let start = ByteSize::from_bytes(offset).as_usize();
        let start = start.saturating_add(block.offset_of(sector));
        let content = match decoded(&mut self.cache, &self.storage, image.map(), index) {
            Ok(content) => content,
            Err(error) => {
                log::warn!("a read of disk {} failed: {error}", disk.id());
                return Ok(Redirected::Failed);
            }
        };
        // An extent never exceeds its block, so the content is always complete.
        let part = content.get(start..start.saturating_add(size.as_usize()));
        part.map_or(Ok(Redirected::Failed), |part| {
            request.copy_next(memory, part).map(after)
        })
    }
}

/// Returns the next action after the worker has completed a part of a read.
fn after(is_complete: bool) -> Redirected {
    if is_complete {
        Redirected::To(Located::Complete)
    } else {
        Redirected::Advanced
    }
}

/// Subtracts `size` from the limit of a turn.
fn spend(bytes_left: &mut ByteSize, size: ByteSize) {
    *bytes_left = bytes_left.checked_sub(size).unwrap_or(ByteSize::ZERO);
}

/// Returns the content of a block.
fn decoded<'cache>(
    cache: &'cache mut BlockCache,
    storage: &Storage,
    map: &ImageMap,
    index: usize,
) -> Result<&'cache [u8], BlockError> {
    cache.content(map, index, |block, stored| {
        let file = match block.file().checked_sub(1) {
            None => DiskFile::Base,
            Some(number) => {
                let first = storage.disk.formatted().map_or(0, |(_, first)| first);
                DiskFile::Referenced(first.saturating_add(number))
            }
        };
        let file = storage.file(file).ok_or(ErrorKind::NotFound)?;
        if storage.disk.alignment().is_some() {
            return kiln_direct_io::read_exact_with(stored, block.position(), |bytes, position| {
                Ok(preadv(file, &mut [IoSliceMut::new(bytes)], position)?)
            });
        }
        let (mut rest, mut position) = (stored, block.position());
        while !rest.is_empty() {
            // The seccomp filter of the worker permits this system call, but not `pread64`.
            let count = match preadv(file, &mut [IoSliceMut::new(rest)], position) {
                Ok(0) => return Err(io::Error::from(ErrorKind::UnexpectedEof)),
                Ok(count) => count,
                Err(Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            };
            rest = rest.get_mut(count..).unwrap_or_default();
            position = position.saturating_add(ByteSize::from_usize(count).as_u64());
        }
        Ok(())
    })
}
