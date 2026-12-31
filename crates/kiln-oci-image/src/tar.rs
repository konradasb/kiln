//! Reader of tar archives.
//!
//! The reader supports the formats that image builders produce: the original format of Unix 7,
//! POSIX.1-1988 (ustar), POSIX.1-2001 (pax), and that of GNU tar with long names and sparse files.
//! Where these formats leave a choice, it interprets an archive like the Go library, with which
//! Docker and containerd unpack their layers.

mod entry;
mod header;
mod pax;
mod sparse;

use std::io::{self, Read};

use kiln_units::ByteSize;
use thiserror::Error;

pub(crate) use entry::{Entry, EntryKind, ExtendedAttribute, Timestamp};
pub(crate) use sparse::{Segment, SparseMap};

use crate::limits::MAX_EXTENDED_HEADER_SIZE;
use header::{Header, HeaderKind};
use pax::PaxRecords;

/// The size of a block, in bytes. An archive consists of blocks.
pub(crate) const BLOCK_SIZE: usize = 512;

/// The size of a block, for positions.
const BLOCK_SIZE_U64: u64 = 512;

/// A block of an archive.
type Block = [u8; BLOCK_SIZE];

/// The archive is invalid.
#[derive(Debug, Error)]
pub enum TarError {
    /// The archive cannot be read.
    #[error(transparent)]
    Read(#[from] io::Error),
    /// The checksum of a header is wrong. This is also the error for a file that is not an archive.
    #[error("invalid tar header")]
    Checksum,
    /// A number in a header is invalid.
    #[error("invalid number in the field `{0}` of a tar header")]
    Number(&'static str),
    /// A record of an extended header is invalid.
    #[error("invalid record in a pax header")]
    Record,
    /// An extended header is too large.
    #[error("an extended tar header has more than {MAX_EXTENDED_HEADER_SIZE} bytes")]
    ExtendedHeaderSize,
    /// The map of a sparse file is invalid.
    #[error("invalid map of a sparse file")]
    SparseMap,
    /// The type of a file is unknown.
    #[error("unknown file type `{}` in a tar header", .0.escape_ascii())]
    Kind(u8),
}

/// A source that can skip content faster than by reading it.
pub(crate) trait Skip: Read {
    /// Skips `count` bytes.
    ///
    /// # Errors
    ///
    /// Fails if the source has fewer bytes, or cannot be read.
    fn skip(&mut self, count: u64) -> io::Result<()>;
}

/// A source that can only be read, for example one that is being decompressed.
pub(crate) struct Sequential<R>(pub(crate) R);

impl<R: Read> Read for Sequential<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.0.read(bytes)
    }
}

impl<R: Read> Skip for Sequential<R> {
    fn skip(&mut self, count: u64) -> io::Result<()> {
        if io::copy(&mut (&mut self.0).take(count), &mut io::sink())? == count {
            Ok(())
        } else {
            Err(io::ErrorKind::UnexpectedEof.into())
        }
    }
}

/// A reader of an archive. After each entry, it is a reader of the content of this entry.
pub(crate) struct TarReader<R> {
    /// The archive.
    source: R,
    /// The number of bytes of the current entry that were not read.
    content: u64,
    /// The number of bytes between the content and the next header.
    padding: u64,
}

impl<R: Skip> TarReader<R> {
    /// Returns a reader that is at the start of an archive.
    pub(crate) fn new(source: R) -> Self {
        Self {
            source,
            content: 0,
            padding: 0,
        }
    }

    /// Returns the source, whose position is after the last header or content that was read.
    pub(crate) fn source(&self) -> &R {
        &self.source
    }

    /// Skips the rest of the current entry, and reads the header of the next one. Returns nothing
    /// at the end of the archive.
    ///
    /// # Errors
    ///
    /// Fails if the archive is invalid, or cannot be read.
    pub(crate) fn next_entry(&mut self) -> Result<Option<Entry>, TarError> {
        let mut records = PaxRecords::default();
        let mut long_path = None;
        let mut long_target = None;
        loop {
            let rest = self.content.checked_add(self.padding);
            self.source.skip(rest.ok_or(TarError::Number("size"))?)?;
            (self.content, self.padding) = (0, 0);
            let Some(header) = self.read_header()? else {
                return Ok(None);
            };
            match header.kind() {
                HeaderKind::PaxRecords => {
                    let content = self.read_extended_header(&header)?;
                    // The records replace those of an earlier header, as in the Go library. The
                    // memory for one entry therefore has a limit.
                    records = PaxRecords::read(&content)?;
                }
                // Docker ignores these records too. Git, for example, stores the ID of a commit.
                HeaderKind::PaxGlobalRecords | HeaderKind::VolumeLabel => {
                    self.start_content(header.size()?)?;
                }
                HeaderKind::LongPath => {
                    long_path = Some(until_zero(self.read_extended_header(&header)?));
                }
                HeaderKind::LongTarget => {
                    long_target = Some(until_zero(self.read_extended_header(&header)?));
                }
                HeaderKind::Entry(kind) => {
                    let names = (long_path, long_target);
                    return self.finish_entry(&header, kind, records, names).map(Some);
                }
            }
        }
    }

    /// Reads a header. Returns nothing at the end of the archive.
    fn read_header(&mut self) -> Result<Option<Header>, TarError> {
        let mut block = [0; BLOCK_SIZE];
        // Some archives lack the zeros at the end.
        if !read_block_or_end(&mut self.source, &mut block)? {
            return Ok(None);
        }
        // GNU tar also ends an archive with a single block of zeros.
        if block.iter().all(|byte| *byte == 0) {
            return Ok(None);
        }
        Header::new(&block).map(Some)
    }

    /// Makes the reader return `size` bytes of content.
    fn start_content(&mut self, size: u64) -> Result<(), TarError> {
        let end = size.checked_next_multiple_of(BLOCK_SIZE_U64);
        self.padding = end.ok_or(TarError::Number("size"))?.saturating_sub(size);
        self.content = size;
        Ok(())
    }

    /// Reads the content of a header that belongs to the next entry.
    fn read_extended_header(&mut self, header: &Header) -> Result<Vec<u8>, TarError> {
        let size = header.size()?;
        if size > MAX_EXTENDED_HEADER_SIZE {
            return Err(TarError::ExtendedHeaderSize);
        }
        self.start_content(size)?;
        let mut content = vec![0; ByteSize::from_bytes(size).as_usize()];
        self.read_exact(&mut content)?;
        Ok(content)
    }

    /// Combines the header of an entry with the extended headers before it.
    fn finish_entry(
        &mut self,
        header: &Header,
        kind: u8,
        records: PaxRecords,
        (long_path, long_target): (Option<Vec<u8>>, Option<Vec<u8>>),
    ) -> Result<Entry, TarError> {
        let kind = if kind == header::OLD_FILE {
            let path = long_path.as_ref().or(records.path.as_ref()).cloned();
            header::type_of_old_file(&path.unwrap_or_else(|| header.path()))
        } else {
            kind
        };
        let stored_size = match records.size {
            Some(size) => size,
            None => header.size()?,
        };
        if !header::has_content(kind) {
            // Some archives specify the size of the target for a hard link, but have no content.
            return entry::link_or_special_file(header, kind, records, long_path, long_target);
        }
        let mut sparse = None;
        if kind == header::GNU_SPARSE {
            sparse = Some(self.read_gnu_map(header, stored_size)?);
        }
        self.start_content(stored_size)?;
        if let Some(map) = &records.sparse {
            sparse = Some(match map.segments() {
                Some(segments) => SparseMap::new(segments, map.size, self.content)?,
                None => self.read_pax_map(map.size)?,
            });
        }
        let sparse = match sparse {
            Some(sparse) => sparse,
            None => SparseMap::whole(self.content)?,
        };
        entry::file(header, kind, records, long_path, sparse)
    }

    /// Reads the map of a sparse file in the format of GNU tar. It starts in the header, and
    /// continues in the blocks after it.
    fn read_gnu_map(&mut self, header: &Header, stored: u64) -> Result<SparseMap, TarError> {
        let mut segments = Vec::new();
        let mut is_extended = sparse::add_gnu_segments(header.sparse_part(), &mut segments)?;
        while is_extended {
            let mut block = [0; BLOCK_SIZE];
            self.source.read_exact(&mut block)?;
            is_extended = sparse::add_gnu_segments(&block, &mut segments)?;
        }
        SparseMap::new(segments, header.real_size()?, stored)
    }

    /// Reads the map of a sparse file in version 1.0 of the pax format, which precedes the content.
    fn read_pax_map(&mut self, size: u64) -> Result<SparseMap, TarError> {
        let mut numbers = sparse::DecimalNumbers::default();
        let segments = loop {
            let mut block = [0; BLOCK_SIZE];
            self.read_exact(&mut block)?;
            if let Some(segments) = numbers.add(&block)? {
                break segments;
            }
        };
        SparseMap::new(segments, size, self.content)
    }
}

impl<R: Read> Read for TarReader<R> {
    /// Reads the content of the current entry.
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = (&mut self.source).take(self.content).read(bytes)?;
        if count == 0 && self.content > 0 && !bytes.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let count_read = ByteSize::from_usize(count).as_u64();
        self.content = self.content.saturating_sub(count_read);
        Ok(count)
    }
}

/// Reads a block. Returns false if the source has ended before the block.
fn read_block_or_end(source: &mut impl Read, block: &mut Block) -> io::Result<bool> {
    let mut length = 0;
    while let Some(rest) = block.get_mut(length..).filter(|rest| !rest.is_empty()) {
        match source.read(rest) {
            Ok(0) if length == 0 => return Ok(false),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => length = length.saturating_add(count),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

/// Removes the first zero and everything after it.
fn until_zero(mut bytes: Vec<u8>) -> Vec<u8> {
    if let Some(end) = bytes.iter().position(|byte| *byte == 0) {
        bytes.truncate(end);
    }
    bytes
}
