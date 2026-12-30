//! The whole memory as a file: all regions consecutively, without the gaps between them.
//!
//! A page of zeros becomes a hole. Most guests never use most of their memory, so holes make the
//! file small, and fast to write and to read. Where the host can identify unused pages, they are
//! not even read.

mod page_runs;
mod streaming;

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fs::File;
use std::io;
use std::iter;
use std::ops::{ControlFlow, Range};
use std::os::fd::AsRawFd;

use kiln_units::{ByteSize, GuestAddress};
use rustix::fs::{SeekFrom, fstat, seek};
use rustix::io::Errno;

use super::{GuestMemory, Region};
use crate::address_range::address_range;
use crate::host::{KNOWS_FILE_RANGES, MappableFile, PAGE_SIZE};
use crate::{DataSearch, MemoryError, RamRange};
pub use page_runs::PageRun;

/// The granularity of holes.
const PAGE: usize = 4096;

/// The size of a write, and therefore the maximum amount of work after a cancellation.
const PIECE: usize = 1 << 20;

/// [`PAGE_SIZE`] as a position in a file.
const HOST_PAGE_SIZE: u64 = ByteSize::from_usize(PAGE_SIZE).as_u64();

/// Whether a part of the memory consists of whole pages of the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostPages {
    /// The part consists of whole pages.
    Whole,
    /// The part shares its pages with others. This is possible only on a host whose pages are
    /// larger than 4 KiB.
    Partial,
}

/// The place of the whole memory in a file.
#[derive(Clone, Copy, Debug)]
pub struct FilePlace<'file> {
    /// The file.
    pub file: &'file File,
    /// The position of the first byte of the memory.
    pub start: u64,
}

impl<'file> From<&'file File> for FilePlace<'file> {
    /// Returns the start of the file.
    fn from(file: &'file File) -> Self {
        Self { file, start: 0 }
    }
}

impl GuestMemory {
    /// Writes the whole memory to an empty file, whose size becomes that of the memory. `goes_on`
    /// is called before each piece with the size of the piece, and stops the operation by returning
    /// `false`. The host starts to write large amounts of data to the disk concurrently, but only a
    /// sync writes all of it and makes the file durable.
    ///
    /// The memory must not change during this operation. Otherwise the file is inconsistent.
    ///
    /// # Errors
    ///
    /// Fails if the data cannot be written.
    pub fn write_to_file(
        &self,
        file: &File,
        goes_on: impl FnMut(u64) -> bool,
    ) -> Result<ControlFlow<()>, MemoryError> {
        self.write_parts_to_file(file, self.parts_with_content(), goes_on)
    }

    /// Returns the parts of the file that may contain data, in ascending order. All other parts are
    /// zeros.
    #[must_use]
    pub fn parts_with_content(&self) -> Vec<Range<u64>> {
        self.used_positions()
            .unwrap_or_else(|| iter::once(0..self.whole_file_size()).collect())
    }

    /// Returns the positions of all used pages in the file, in ascending order, or `None` if they
    /// are unknown. All other pages are zeros.
    fn used_positions(&self) -> Option<Vec<Range<u64>>> {
        if let Some(file) = &self.shared.file {
            let mut positions = Vec::new();
            let all = 0..self.whole_file_size();
            for_each_data(&mut DataSearch::default(), file, all, |data| {
                positions.push(data);
                Ok(())
            })
            .ok()?;
            return Some(positions);
        }
        let table = self.shared.present.get();
        // Withheld content is not in the page table, and may be anything.
        if self.is_withheld() && !KNOWS_FILE_RANGES {
            return None;
        }
        let mut positions = Vec::new();
        for (region, (range, region_position)) in
            self.shared.regions.iter().zip(self.places_in_file())
        {
            let addresses = address_range(self, range).ok()?;
            let end = addresses.start.checked_add(addresses.length)?;
            let used = table.and_then(|table| table.among(&(addresses.start..end)));
            // A forked process can neither use the page table of its parent nor open its own.
            for used in used.or_else(|| region.mapping.used_addresses())? {
                let start = used.start.checked_sub(addresses.start)?;
                let end = used.end.checked_sub(addresses.start)?;
                positions
                    .push(region_position.checked_add(start)?..region_position.checked_add(end)?);
            }
        }
        Some(positions)
    }

    /// Like [`Self::write_to_file`], but writes only the parts of the memory at these positions,
    /// which count from the start of the memory. All other parts become holes, regardless of the
    /// content of the memory.
    ///
    /// The data stays in the page cache until the caller syncs the file. An earlier write-back is
    /// slower on SSDs, see decision 0181.
    ///
    /// # Errors
    ///
    /// Fails if the data cannot be written.
    pub fn write_parts_to_file<'file>(
        &self,
        place: impl Into<FilePlace<'file>>,
        parts: impl IntoIterator<Item = Range<u64>>,
        goes_on: impl FnMut(u64) -> bool,
    ) -> Result<ControlFlow<()>, MemoryError> {
        let FilePlace { file, start } = place.into();
        let written = self.for_each_piece(parts, goes_on, |part, piece| {
            let position = part.region_position.saturating_add(start);
            part.region.write_piece(piece, file, position)
        })?;
        if written.is_break() {
            return Ok(ControlFlow::Break(()));
        }
        // The file may end with a hole.
        let size = self.whole_file_size();
        file.set_len(start.saturating_add(size))
            .map_err(|source| not_written(ByteSize::from_bytes(size), source))?;
        Ok(ControlFlow::Continue(()))
    }

    /// Overwrites parts of a file that has an old content of the memory. Zeros are written too.
    ///
    /// # Errors
    ///
    /// Fails if the data cannot be written.
    pub fn overwrite_parts_of_file<'file>(
        &self,
        place: impl Into<FilePlace<'file>>,
        parts: impl IntoIterator<Item = Range<u64>>,
        goes_on: impl FnMut(u64) -> bool,
    ) -> Result<ControlFlow<()>, MemoryError> {
        let FilePlace { file, start } = place.into();
        self.for_each_piece(parts, goes_on, |part, piece| {
            let position = part.region_position.saturating_add(start);
            part.region.write_bytes(piece, file, position)
        })
    }

    /// Calls `write` for each piece of these parts, with its region and its offsets there.
    /// `goes_on` is called before each piece, with its size.
    fn for_each_piece(
        &self,
        parts: impl IntoIterator<Item = Range<u64>>,
        mut goes_on: impl FnMut(u64) -> bool,
        mut write: impl FnMut(&RegionPart<'_>, Range<usize>) -> io::Result<()>,
    ) -> Result<ControlFlow<()>, MemoryError> {
        for positions in parts {
            for part in self.parts_in_regions(positions) {
                for piece in part.pieces() {
                    if !goes_on(u64::try_from(piece.len()).unwrap_or(u64::MAX)) {
                        return Ok(ControlFlow::Break(()));
                    }
                    write(&part, piece)
                        .map_err(|source| not_written(part.region.range.size, source))?;
                }
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// Reads the content of the memory from several files, each of which has the size of the whole
    /// memory. The parts are the positions to read from each file, in ascending order. The files
    /// must not change, and the memory must contain zeros at these positions. Memory without
    /// content in its file remains zero, so the caller has to check the sizes of the files
    /// afterwards ([`Self::check_whole_file`]).
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read, or if a part of the memory has been mapped from a file. On
    /// macOS, the read of a file to its own mapping would never end, and would block every other
    /// process that opens the file.
    pub fn read_data_of_whole_files<'files>(
        &self,
        parts: impl IntoIterator<Item = (&'files File, Range<u64>)>,
    ) -> Result<(), MemoryError> {
        let mut search = DataSearch::default();
        for (file, positions) in parts {
            for part in self.parts_in_regions(positions) {
                if part.region.mapping.is_watched() {
                    let source = io::Error::other("the memory is mapped from a file");
                    return Err(not_read(part.region.range, source));
                }
                let read = part.region.read_data(&mut search, file, &part);
                read.map_err(|source| not_read(part.region.range, source))?;
            }
        }
        Ok(())
    }

    /// Divides positions in the file into parts that consist of whole pages of the host, and the
    /// rest. Only the former can be mapped.
    pub fn split_at_host_pages(
        &self,
        positions: Range<u64>,
    ) -> impl Iterator<Item = (HostPages, Range<u64>)> {
        self.parts_in_regions(positions).flat_map(|part| {
            let Range { start, end } = part.offsets;
            let whole = whole_pages(start..end);
            // The mapping needs an aligned position in the file too.
            let is_aligned = part.position_of(0).is_multiple_of(HOST_PAGE_SIZE);
            let whole = whole.filter(|_| is_aligned).unwrap_or(end..end);
            let parts = [
                (HostPages::Partial, start..whole.start),
                (HostPages::Whole, whole.clone()),
                (HostPages::Partial, whole.end..end),
            ];
            let parts = parts.into_iter().filter(|(_, offsets)| !offsets.is_empty());
            parts.map(move |(pages, offsets)| {
                (
                    pages,
                    part.position_of(offsets.start)..part.position_of(offsets.end),
                )
            })
        })
    }

    /// Maps parts of several files, each of which has the size of the whole memory, in place of the
    /// current content of the memory. The parts are the positions to map from each file, and must
    /// consist of whole pages of the host ([`Self::split_at_host_pages`]). Each page is read at its
    /// first access, and copied at its first write. The files are never written to, and must not
    /// change until the memory is cleared.
    ///
    /// If a file becomes unreadable later, [`Self::check_content`] reports the loss.
    ///
    /// # Errors
    ///
    /// Fails if the mapping cannot be created. The memory may be partially mapped then.
    pub fn map_whole_files<'files>(
        &self,
        parts: impl IntoIterator<Item = (&'files File, Range<u64>)>,
    ) -> Result<(), MemoryError> {
        self.declare_withheld();
        let size = self.whole_file_size();
        let not_mapped = |size| {
            move |source| MemoryError::Host {
                action: "map a file as",
                size,
                source,
            }
        };
        let mut files = BTreeMap::new();
        for (file, positions) in parts {
            let file = match files.entry(file.as_raw_fd()) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(new) => {
                    let file = MappableFile::new(file, size);
                    new.insert(file.map_err(not_mapped(ByteSize::from_bytes(size)))?)
                }
            };
            for part in self.parts_in_regions(positions) {
                let Range { start, end } = part.offsets;
                let position = part.position_of(start);
                let length = end.saturating_sub(start);
                let mapped = part
                    .region
                    .mapping
                    .replace_with_file(start, length, file, position);
                let mapped = mapped.unwrap_or_else(|| Err(io::ErrorKind::InvalidInput.into()));
                mapped.map_err(not_mapped(ByteSize::from_usize(length)))?;
            }
        }
        Ok(())
    }

    /// Includes a file in the checks of [`Self::check_file_sizes`] until the memory is cleared. The
    /// caller has mapped it with [`Self::map_whole_files`]. The file must contain all of the
    /// memory.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of open files.
    pub fn check_size_of(&self, file: &File) -> Result<(), MemoryError> {
        let size = ByteSize::from_bytes(self.whole_file_size());
        let recorded = self.shared.sizes.record(file, size);
        recorded.map_err(|source| MemoryError::Host {
            action: "keep the file of",
            size,
            source,
        })
    }

    /// Checks that a file contains all of the memory. A search for data cannot distinguish a
    /// truncated file from one that ends with a hole, so the caller checks the size afterwards.
    ///
    /// # Errors
    ///
    /// Fails if the file is too small, or if the host cannot determine its size.
    pub fn check_whole_file(&self, file: &File) -> Result<(), MemoryError> {
        let needed = ByteSize::from_bytes(self.whole_file_size());
        let found = fstat(file).map_err(|source| MemoryError::Host {
            action: "examine the file of",
            size: needed,
            source: source.into(),
        })?;
        let actual = ByteSize::from_bytes(u64::try_from(found.st_size).unwrap_or(0));
        if actual < needed {
            return Err(MemoryError::FileTooSmall { actual, needed });
        }
        Ok(())
    }

    /// Returns the size of the file.
    #[must_use]
    pub fn whole_file_size(&self) -> u64 {
        // The sizes were added up without an overflow when the memory was created.
        self.places_in_file()
            .fold(0, |sum, (range, _)| sum.saturating_add(range.size.as_u64()))
    }

    /// Returns the pieces of this size that contain data in the file, in ascending address order.
    /// All other pieces are zeros. The start of a piece is a multiple of its size. The last piece
    /// of a region can be smaller.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be examined.
    pub fn pieces_with_data(
        &self,
        file: &File,
        piece_size: ByteSize,
    ) -> Result<Vec<RamRange>, MemoryError> {
        let mut pieces = Vec::new();
        for (range, position) in self.places_in_file() {
            let mut next = ByteSize::ZERO;
            while next < range.size {
                let from = position.saturating_add(next.as_u64());
                let data = match seek(file, SeekFrom::Data(from)) {
                    Ok(data) => ByteSize::from_bytes(data.saturating_sub(position)),
                    // The rest of the file is a hole.
                    Err(Errno::NXIO) => break,
                    Err(error) => return Err(not_read(range, error.into())),
                };
                let Some(piece) = piece_at(range, data, piece_size) else {
                    break;
                };
                pieces.push(piece);
                let after = piece.start.checked_offset_from(range.start);
                let after = after.and_then(|start| start.checked_add(piece.size));
                next = after.unwrap_or(range.size);
            }
        }
        Ok(pieces)
    }

    /// Reads a range of the memory from the file. Holes are read as zeros.
    ///
    /// # Errors
    ///
    /// Fails if the range is not entirely in one region, or if the file is unreadable or too short.
    pub fn read_part_of_whole_file(&self, file: &File, part: RamRange) -> Result<(), MemoryError> {
        let position = self.position_in_whole_file(part.start);
        let position = position.ok_or(MemoryError::OutOfBounds {
            address: part.start,
            size: part.size,
        })?;
        self.read_from_file(part.start, part.size, file, position)
    }

    /// Returns the position of an address in the file, if the address is in RAM.
    #[must_use]
    pub fn position_in_whole_file(&self, address: GuestAddress) -> Option<u64> {
        self.places_in_file().find_map(|(range, position)| {
            let offset = address.checked_offset_from(range.start)?;
            (offset < range.size).then(|| position.checked_add(offset.as_u64()))?
        })
    }

    /// Returns the ranges of RAM for a part of the file, in ascending order. There are several
    /// ranges if the part spans a gap between regions, and none beyond the end of the file.
    pub fn parts_of_whole_file(&self, positions: Range<u64>) -> impl Iterator<Item = RamRange> {
        self.parts_in_regions(positions).filter_map(|part| {
            let offset = ByteSize::from_usize(part.offsets.start);
            Some(RamRange {
                start: part.region.range.start.checked_add(offset)?,
                size: ByteSize::from_usize(part.offsets.len()),
            })
        })
    }

    /// Like [`Self::parts_of_whole_file`], with offsets into the regions.
    fn parts_in_regions(&self, positions: Range<u64>) -> impl Iterator<Item = RegionPart<'_>> {
        let regions = self.shared.regions.iter().zip(self.places_in_file());
        regions.filter_map(move |(region, (range, region_position))| {
            let start = positions.start.saturating_sub(region_position);
            let end = positions.end.checked_sub(region_position)?;
            let end = end.min(range.size.as_u64());
            (start < end).then_some(RegionPart {
                region,
                region_position,
                offsets: usize::try_from(start).ok()?..usize::try_from(end).ok()?,
            })
        })
    }

    /// Returns each region and its position in the file.
    fn places_in_file(&self) -> impl Iterator<Item = (RamRange, u64)> {
        let mut position = 0_u64;
        self.shared.regions.iter().map(move |region| {
            let start = position;
            // The sizes were added up without an overflow when the memory was created.
            position = position.saturating_add(region.range.size.as_u64());
            (region.range, start)
        })
    }
}

/// A part of a region in the file.
struct RegionPart<'memory> {
    /// The region.
    region: &'memory Region,
    /// The position of the region in the file.
    region_position: u64,
    /// The part, as offsets into the region.
    offsets: Range<usize>,
}

impl RegionPart<'_> {
    /// Divides the part into pieces of up to [`PIECE`] bytes.
    fn pieces(&self) -> impl Iterator<Item = Range<usize>> + use<> {
        let end = self.offsets.end;
        let starts = self.offsets.clone().step_by(PIECE);
        starts.map(move |start| start..start.saturating_add(PIECE).min(end))
    }

    /// Returns the position in the file for this offset into the region.
    fn position_of(&self, offset: usize) -> u64 {
        // The file size is the sum of all region sizes, which does not overflow.
        let offset = u64::try_from(offset).unwrap_or(u64::MAX);
        self.region_position.saturating_add(offset)
    }
}

/// Returns the whole pages of the host in a range of offsets, or `None` if it contains none.
fn whole_pages(offsets: Range<usize>) -> Option<Range<usize>> {
    let start = offsets.start.checked_next_multiple_of(PAGE_SIZE)?;
    let end = offsets.end.checked_sub(offsets.end % PAGE_SIZE)?;
    (start < end).then_some(start..end)
}

/// Returns the piece of a region that contains the byte at this offset, if there is one.
fn piece_at(range: RamRange, offset: ByteSize, piece_size: ByteSize) -> Option<RamRange> {
    if offset >= range.size {
        return None;
    }
    let within = offset.as_u64().checked_rem(piece_size.as_u64())?;
    let start = ByteSize::from_bytes(offset.as_u64().checked_sub(within)?);
    Some(RamRange {
        start: range.start.checked_add(start)?,
        size: range.size.checked_sub(start)?.min(piece_size),
    })
}

/// Returns the error for a region that cannot be read from a file.
fn not_read(range: RamRange, source: io::Error) -> MemoryError {
    MemoryError::File {
        address: range.start,
        size: range.size,
        source,
    }
}

/// Returns the error for a region that cannot be written to a file.
fn not_written(size: ByteSize, source: io::Error) -> MemoryError {
    MemoryError::Host {
        action: "write to a file",
        size,
        source,
    }
}

impl Region {
    /// Writes the non-zero pages of a piece. `position` is that of the region in the file.
    fn write_piece(&self, piece: Range<usize>, file: &File, position: u64) -> io::Result<()> {
        self.page_runs(piece).try_for_each(|run| match run {
            PageRun::Content(bytes) => self.write_bytes(bytes, file, position),
            PageRun::Zeros(_) => Ok(()),
        })
    }

    /// Writes a range of the region.
    fn write_bytes(&self, bytes: Range<usize>, file: &File, position: u64) -> io::Result<()> {
        let position = u64::try_from(bytes.start)
            .ok()
            .and_then(|start| position.checked_add(start))
            .ok_or(io::ErrorKind::InvalidInput)?;
        self.mapping
            .write_to_file(bytes.start, bytes.len(), file, position)
            .ok_or(io::ErrorKind::InvalidInput)?
    }

    /// Reads the content of a file for a part of the region, and skips the holes.
    fn read_data<'files>(
        &self,
        search: &mut DataSearch<'files>,
        file: &'files File,
        part: &RegionPart<'_>,
    ) -> io::Result<()> {
        let position_of = |offset: usize| {
            let offset = u64::try_from(offset).ok();
            let position = offset.and_then(|offset| part.region_position.checked_add(offset));
            position.ok_or(io::ErrorKind::InvalidInput)
        };
        let positions = position_of(part.offsets.start)?..position_of(part.offsets.end)?;
        for_each_data(search, file, positions, |data| {
            let offset = usize::try_from(data.start.abs_diff(part.region_position));
            let length = usize::try_from(data.end.abs_diff(data.start));
            let (Ok(offset), Ok(length)) = (offset, length) else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            self.mapping
                .read_from_file(offset, length, file, data.start)
                .ok_or(io::ErrorKind::InvalidInput)??;
            self.mark_written(offset, ByteSize::from_usize(length));
            Ok(())
        })
    }
}

/// Calls a function for each range of these positions that is not a hole of the file.
fn for_each_data<'files>(
    search: &mut DataSearch<'files>,
    file: &'files File,
    positions: Range<u64>,
    mut call: impl FnMut(Range<u64>) -> io::Result<()>,
) -> io::Result<()> {
    let mut position = positions.start;
    while let Some(data) = search.next_data(file, position..positions.end)? {
        let end = data.end;
        call(data)?;
        // The file may be truncated concurrently, which would otherwise cause an endless loop.
        position = end.max(position.saturating_add(1));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[cfg(test)]
mod tests;
