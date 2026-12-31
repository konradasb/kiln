//! Conversion of an image to a sparse raw file.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use thiserror::Error;

use crate::block::BlockError;
use crate::block_cache::BlockCache;
use crate::image_map::{ImageMap, Place, SECTOR_SIZE};

/// The number of sectors that are copied at once, which is 1 MiB.
const SECTORS_AT_ONCE: u64 = 2048;

/// The size of the pieces that become holes if they contain only zeros. Most file systems allocate
/// storage in blocks of this size.
const HOLE_SIZE: usize = 4096;

/// The reason why an image cannot be converted.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ConversionError {
    /// The host cannot read the image.
    #[error("cannot read the image: {0}")]
    Read(#[source] io::Error),
    /// A block of the image cannot be decoded.
    #[error(transparent)]
    Block(#[from] BlockError),
    /// The host cannot write the raw file, for example because the storage is full.
    #[error("cannot write the raw image: {0}")]
    Write(#[source] io::Error),
    /// The caller no longer wants the file.
    #[error("the conversion was interrupted")]
    Interrupted,
}

/// Writes the content of an image to an empty file, which is durable when this function returns.
/// Zeros become holes. `files` contains the image and the files that it refers to, in the order of
/// [`ImageMap::read`].
///
/// # Errors
///
/// Fails if a file cannot be read or written, if the image is damaged, or once `is_wanted` returns
/// false. The content of the file is then undefined.
pub fn convert_to_raw(
    map: &ImageMap,
    files: &[&File],
    raw: &File,
    is_wanted: impl Fn() -> bool,
) -> Result<(), ConversionError> {
    let size = map.sector_count().saturating_mul(SECTOR_SIZE);
    raw.set_len(size).map_err(ConversionError::Write)?;
    let mut cache = BlockCache::default();
    let mut buffer = Vec::new();
    let mut next = 0;
    while next < map.sector_count() {
        if !is_wanted() {
            return Err(ConversionError::Interrupted);
        }
        let run = map.run(next..map.sector_count());
        let end = match run.place {
            Place::Zeros => run.end,
            _ => run.end.min(next.saturating_add(SECTORS_AT_ONCE)),
        };
        // The size is at most 1 MiB.
        let size = end.saturating_sub(next).saturating_mul(SECTOR_SIZE);
        let size = usize::try_from(size).unwrap_or(0);
        let target = next.saturating_mul(SECTOR_SIZE);
        match run.place {
            Place::Zeros => {}
            Place::File { file, position } => {
                buffer.resize(size, 0);
                read(files, file, &mut buffer, position).map_err(ConversionError::Read)?;
                write_sparse(raw, &buffer, target)?;
            }
            Place::Block(index) => {
                let content = cache.content(map, index, |block, stored| {
                    read(files, block.file(), stored, block.position())
                })?;
                let start = map.block(index).map_or(0, |block| block.offset_of(next));
                let content = content.get(start..).unwrap_or_default();
                write_sparse(raw, content.get(..size).unwrap_or(content), target)?;
            }
        }
        next = end;
    }
    kiln_file_sync::sync_all(raw).map_err(ConversionError::Write)
}

/// Fills `buffer` with the bytes at `position` in the file with this index.
fn read(files: &[&File], file: usize, buffer: &mut [u8], position: u64) -> io::Result<()> {
    let file = files.get(file).ok_or(io::ErrorKind::NotFound)?;
    file.read_exact_at(buffer, position)
}

/// Writes `content` to an empty file, except for pieces that contain only zeros.
fn write_sparse(raw: &File, content: &[u8], position: u64) -> Result<(), ConversionError> {
    let mut position = position;
    let mut rest = content;
    while !rest.is_empty() {
        let has_data = !is_zero(rest.chunks(HOLE_SIZE).next().unwrap_or_default());
        let pieces = rest.chunks(HOLE_SIZE);
        let similar = pieces.take_while(|piece| is_zero(piece) != has_data);
        let size = similar.map(<[u8]>::len).sum();
        let (start, others) = rest.split_at_checked(size).unwrap_or((rest, &[]));
        if has_data {
            let written = raw.write_all_at(start, position);
            written.map_err(ConversionError::Write)?;
        }
        position = position.saturating_add(u64::try_from(size).unwrap_or(0));
        rest = others;
    }
    Ok(())
}

/// Returns whether all bytes are zero.
fn is_zero(bytes: &[u8]) -> bool {
    bytes.iter().all(|byte| *byte == 0)
}
