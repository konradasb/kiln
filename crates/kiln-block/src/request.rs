//! The execution and completion of a driver's requests.
//!
//! A chain consists of a device-readable header, the data, and one device-writable byte for the
//! status. The driver can divide this layout into buffers arbitrarily.

use std::io;
use std::ops::Range;

use kiln_memory::GuestMemory;
use kiln_overlay::{Overlay, Place};
use kiln_units::ByteSize;
use kiln_virtio::{Buffers, Chain, QueueError};

use crate::activity::DiskOperation;
use crate::disk::SECTOR_SIZE;
use crate::disk_ring::DiskFile;
use crate::ring::{Clearing, Operation};

mod demand;
mod parts_ahead;
#[cfg(kani)]
mod proofs;

pub(crate) use demand::{Demand, MAX_CLEARED_SECTORS};
#[cfg(test)]
pub(crate) use parts_ahead::ranges_of;

/// The size of the status.
const STATUS_SIZE: ByteSize = ByteSize::from_bytes(1);

/// The status of a completed request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Status {
    /// The request succeeded.
    Done,
    /// The host failed to execute a valid request.
    Failed,
    /// The request is invalid, for example because it is beyond the end of the disk.
    Invalid,
    /// The operation is unsupported.
    Unsupported,
}

impl Status {
    /// Returns the value for the driver.
    fn number(self) -> u8 {
        match self {
            Self::Done => 0,
            Self::Failed | Self::Invalid => 1,
            Self::Unsupported => 2,
        }
    }
}

/// A completed chain.
#[derive(Debug)]
pub(crate) struct Answer {
    /// The chain.
    pub(crate) chain: Chain,
    /// The status.
    pub(crate) status: Status,
    /// The operation for the statistics, if the request is an I/O request.
    pub(crate) operation: Option<DiskOperation>,
    /// The number of data bytes that were written to the chain.
    data_size: u32,
}

/// A request that requires the kernel.
#[derive(Debug)]
pub(crate) struct Request {
    /// The chain.
    chain: Chain,
    /// The operation.
    action: Action,
    /// The number of completed data bytes.
    done: ByteSize,
    /// The part to submit next.
    part: FilePart,
    /// The end of the parts that [`Self::parts_ahead`] has returned, counted from the start of the
    /// data. It is missing until a part has waited for the storage.
    announced: Option<ByteSize>,
}

/// The effect of a completed operation of the kernel on a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Advance {
    /// The request is complete.
    Complete,
    /// The remainder has to be submitted.
    Partial,
    /// The kernel has transferred no data, because the file is shorter than the disk.
    Nothing,
}

/// The result of [`Request::locate`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Located {
    /// The next part is in a file, so the kernel has to process it.
    InFile,
    /// The request is complete, because the remaining data was in no file.
    Complete,
    /// The next part consists of zeros, and has to wait for the next turn.
    Postponed,
}

/// The part of a request that the kernel processes in one operation.
#[derive(Clone, Copy, Debug)]
struct FilePart {
    /// The file.
    file: DiskFile,
    /// The position in the file.
    position: u64,
    /// The size in bytes.
    size: ByteSize,
}

/// The location of the next part of a request.
#[derive(Clone, Copy, Debug)]
enum Part {
    /// The part is in a file, and the request contains its position.
    InFile,
    /// This number of bytes is in no file, because it is beyond the end of the base and was never
    /// written. The bytes are zeros.
    Zeros(ByteSize),
    /// This number of bytes is not discarded, because it is not in the overlay.
    Kept(ByteSize),
}

/// The operation of a request.
#[derive(Clone, Copy, Debug)]
enum Action {
    /// Read this range.
    Read(DataRange),
    /// Write a range.
    Write {
        /// The range.
        range: DataRange,
        /// Whether the data must be durable at completion.
        is_durable: bool,
    },
    /// Deallocate a range. Its content is undefined afterwards.
    Discard(DataRange),
    /// Replace the content of a range with zeros.
    WriteZeroes(DataRange, Clearing),
    /// Flush.
    Flush,
}

/// A range of a disk in bytes.
#[derive(Clone, Copy, Debug)]
struct DataRange {
    /// The start.
    position: u64,
    /// The length.
    size: ByteSize,
}

impl DataRange {
    /// Returns the sectors that contain the range.
    fn sectors(self) -> Range<u64> {
        let end = self.position.saturating_add(self.size.as_u64());
        self.position / SECTOR_SIZE..end.div_ceil(SECTOR_SIZE)
    }

    /// Returns the position in a raw file.
    fn in_file(self, file: DiskFile) -> FilePart {
        FilePart {
            file,
            position: self.position,
            size: self.size,
        }
    }

    /// Returns the position in the file of `place`, unless no file contains the range.
    fn in_place(self, overlay: &Overlay, place: Place) -> Option<FilePart> {
        let file = match place {
            Place::Base => DiskFile::Base,
            Place::BeyondBase => return None,
            Place::Layer(number) => DiskFile::Layer(number),
            Place::Overlay => DiskFile::Overlay,
        };
        let start = overlay.data_position(place, self.position / SECTOR_SIZE)?;
        Some(FilePart {
            file,
            position: start.saturating_add(self.position % SECTOR_SIZE),
            size: self.size,
        })
    }
}

impl Action {
    /// Returns the range of the disk, unless the operation applies to the whole disk.
    fn range(&self) -> Option<DataRange> {
        match self {
            Self::Read(range)
            | Self::Write { range, .. }
            | Self::Discard(range)
            | Self::WriteZeroes(range, _) => Some(*range),
            Self::Flush => None,
        }
    }
}

impl Answer {
    /// Writes the status. Returns the chain and the number of bytes written to it.
    pub(crate) fn write_status(self, memory: &GuestMemory) -> Result<(Chain, u32), QueueError> {
        let mut writable = self.chain.writable();
        writable.take(size_without_status(&self.chain)?)?;
        writable.write(memory, &self.status.number())?;
        // The count covers only the initial bytes without a gap. The status is the last byte, so it
        // counts only if all data before it was written.
        let is_whole = self.status == Status::Done;
        let written = self.data_size.saturating_add(u32::from(is_whole));
        Ok((self.chain, written))
    }
}

impl Request {
    /// Records the successful operation of the kernel on the current part. `count` is its result.
    pub(crate) fn end_part(&mut self, count: u32) -> Advance {
        let size = match self.action {
            Action::Flush => return Advance::Complete,
            Action::Read(_) | Action::Write { .. } if count == 0 => return Advance::Nothing,
            Action::Read(_) | Action::Write { .. } => ByteSize::from_bytes(count.into()),
            // The kernel processes the whole part, and returns zero.
            Action::Discard(_) | Action::WriteZeroes(..) => self.part.size,
        };
        if self.advance(size) {
            Advance::Complete
        } else {
            Advance::Partial
        }
    }

    /// Records completed bytes. Returns whether the request is complete.
    fn advance(&mut self, size: ByteSize) -> bool {
        self.done = self.done.checked_add(size).unwrap_or(self.done);
        let range = self.action.range();
        range.is_none_or(|range| self.done >= range.size)
    }

    /// Determines the location of the remaining data, or of its first part. Data that is in no file
    /// is completed immediately, with zeros, as long as `bytes_left` permits. A discard skips data
    /// that is not in the overlay.
    pub(crate) fn locate(
        &mut self,
        overlay: Option<&Overlay>,
        memory: &GuestMemory,
        bytes_left: &mut ByteSize,
    ) -> Result<Located, QueueError> {
        loop {
            let part = match (overlay, self.action) {
                (Some(overlay), Action::Discard(range)) => self.locate_own(overlay, range),
                _ => self.locate_part(overlay),
            };
            let size = match part {
                Part::InFile => return Ok(Located::InFile),
                Part::Kept(size) => size,
                Part::Zeros(size) => {
                    let size = size.min(*bytes_left);
                    if size == ByteSize::ZERO {
                        return Ok(Located::Postponed);
                    }
                    self.buffers_of(self.chain.writable(), size)?
                        .clear(memory)?;
                    *bytes_left = bytes_left.checked_sub(size).unwrap_or(ByteSize::ZERO);
                    size
                }
            };
            if self.advance(size) {
                return Ok(Located::Complete);
            }
        }
    }

    /// Determines the next part of a discard, which applies only to data in the overlay itself. The
    /// overlay is locked meanwhile, so the time must not depend on the content of the layers.
    fn locate_own(&mut self, overlay: &Overlay, range: DataRange) -> Part {
        let rest = self.rest_of(range);
        let Some(own) = overlay.next_own(rest.sectors()) else {
            return Part::Kept(rest.size);
        };
        let start = own.start.saturating_mul(SECTOR_SIZE).max(rest.position);
        if start > rest.position {
            return Part::Kept(ByteSize::from_bytes(start.saturating_sub(rest.position)));
        }
        let end = own.end.saturating_mul(SECTOR_SIZE);
        let size = ByteSize::from_bytes(end.saturating_sub(start)).min(rest.size);
        match (DataRange { size, ..rest }).in_place(overlay, Place::Overlay) {
            Some(located) => {
                self.part = located;
                Part::InFile
            }
            // The overlay has a position for each of its sectors.
            None => Part::Kept(size),
        }
    }

    /// Returns the part of a range that is not complete.
    fn rest_of(&self, range: DataRange) -> DataRange {
        DataRange {
            position: range.position.saturating_add(self.done.as_u64()),
            size: range.size.checked_sub(self.done).unwrap_or(ByteSize::ZERO),
        }
    }

    /// Determines the location of the next part.
    fn locate_part(&mut self, overlay: Option<&Overlay>) -> Part {
        let Some(range) = self.action.range() else {
            return Part::InFile;
        };
        let rest = self.rest_of(range);
        let (part, place) = match (overlay, self.action) {
            (None, _) => (rest, Place::Base),
            (Some(_), Action::Write { .. } | Action::WriteZeroes(..)) => (rest, Place::Overlay),
            (Some(overlay), _) => {
                let run = overlay.run(rest.sectors());
                let end = run.end.saturating_mul(SECTOR_SIZE);
                let size = ByteSize::from_bytes(end.saturating_sub(rest.position));
                let first = DataRange {
                    size: size.min(rest.size),
                    ..rest
                };
                (first, run.place)
            }
        };
        let located = match overlay {
            None => Some(part.in_file(DiskFile::Base)),
            Some(overlay) => part.in_place(overlay, place),
        };
        match located {
            Some(located) => {
                self.part = located;
                Part::InFile
            }
            None => Part::Zeros(part.size),
        }
    }

    /// Returns the buffers for the next `size` bytes.
    fn buffers_of<'chain>(
        &self,
        mut data: Buffers<'chain>,
        size: ByteSize,
    ) -> Result<Buffers<'chain>, QueueError> {
        data.take(self.done)?;
        data.take(size)
    }

    /// Returns the sectors whose content the request changes.
    pub(crate) fn changed_sectors(&self) -> Option<Range<u64>> {
        match self.action {
            Action::Write { range, .. }
            | Action::Discard(range)
            | Action::WriteZeroes(range, _) => Some(range.sectors()),
            Action::Read(_) | Action::Flush => None,
        }
    }

    /// Returns the file that the located part reads, if any, and the positions in it.
    pub(crate) fn read_positions(&self) -> Option<(DiskFile, Range<u64>)> {
        let is_read = matches!(self.action, Action::Read(_));
        let FilePart {
            file,
            position,
            size,
        } = self.part;
        is_read.then(|| (file, position..position.saturating_add(size.as_u64())))
    }

    /// Returns the positions in the base that the located part reads, if any.
    pub(crate) fn base_positions(&self) -> Option<Range<u64>> {
        let (file, positions) = self.read_positions()?;
        (file == DiskFile::Base).then_some(positions)
    }

    /// Replaces the located part with `size` bytes at a position in a file.
    pub(crate) fn redirect(&mut self, file: DiskFile, position: u64, size: ByteSize) {
        self.part = FilePart {
            file,
            position,
            size,
        };
    }

    /// Completes the next `size` bytes of a read with zeros. Returns whether the request is
    /// complete.
    pub(crate) fn clear_next(
        &mut self,
        memory: &GuestMemory,
        size: ByteSize,
    ) -> Result<bool, QueueError> {
        self.buffers_of(self.chain.writable(), size)?
            .clear(memory)?;
        Ok(self.advance(size))
    }

    /// Completes the next bytes of a read with `content`. Returns whether the request is complete.
    pub(crate) fn copy_next(
        &mut self,
        memory: &GuestMemory,
        content: &[u8],
    ) -> Result<bool, QueueError> {
        let size = ByteSize::from_usize(content.len());
        self.buffers_of(self.chain.writable(), size)?
            .write(memory, content)?;
        Ok(self.advance(size))
    }

    /// Returns whether the request is a discard.
    pub(crate) fn is_discard(&self) -> bool {
        matches!(self.action, Action::Discard(_))
    }

    /// Returns the status for an error of the kernel.
    pub(crate) fn status_of(&self, error: &io::Error) -> Status {
        let is_clearing = matches!(self.action, Action::Discard(_) | Action::WriteZeroes(..));
        match error.raw_os_error() {
            // The storage does not support the operation, or not for this range: a block device
            // requires whole blocks. The driver then writes zeros instead.
            Some(libc::EOPNOTSUPP | libc::EINVAL) if is_clearing => Status::Unsupported,
            _ => Status::Failed,
        }
    }

    /// Returns whether the request is a write that must be durable at completion.
    pub(crate) fn is_durable_write(&self) -> bool {
        matches!(
            self.action,
            Action::Write {
                is_durable: true,
                ..
            }
        )
    }

    /// Returns the size to charge to the rate limits. Zeros that keep their storage count as
    /// written data, because a block device without support for them receives the data.
    pub(crate) fn charged_size(&self) -> ByteSize {
        match self.action {
            Action::Read(range)
            | Action::Write { range, .. }
            | Action::WriteZeroes(range, Clearing::Keep) => range.size,
            Action::Discard(_) | Action::WriteZeroes(_, Clearing::Deallocate) | Action::Flush => {
                ByteSize::ZERO
            }
        }
    }

    /// Returns the operation that clears the current part.
    fn clear(&self, clearing: Clearing) -> Operation<'_> {
        Operation::Clear {
            file: self.part.file,
            position: self.part.position,
            size: self.part.size,
            // An overlay is sparse in any case.
            clearing: match self.part.file {
                DiskFile::Base => clearing,
                DiskFile::Overlay | DiskFile::Layer(_) | DiskFile::Referenced(_) => {
                    Clearing::Deallocate
                }
            },
        }
    }

    /// Returns whether the request has no data.
    pub(crate) fn is_flush(&self) -> bool {
        matches!(self.action, Action::Flush)
    }

    /// Returns the chain of a request that another session repeats.
    pub(crate) fn into_chain(self) -> Chain {
        self.chain
    }

    /// Returns the response for a completed request.
    pub(crate) fn into_answer(self, status: Status) -> Answer {
        let (operation, data_size) = match self.action {
            Action::Read(range) => {
                // A chain is smaller than 4 GiB.
                let size = u32::try_from(self.done.as_u64()).unwrap_or(0);
                (Some(DiskOperation::Read(range.size)), size)
            }
            Action::Write { range, .. } => (Some(DiskOperation::Write(range.size)), 0),
            Action::Flush => (Some(DiskOperation::Flush), 0),
            Action::Discard(_) | Action::WriteZeroes(..) => (None, 0),
        };
        Answer {
            chain: self.chain,
            status,
            operation,
            data_size,
        }
    }

    /// Returns the operation for the located part.
    pub(crate) fn operation(&self) -> Result<Operation<'_>, QueueError> {
        match self.action {
            Action::Read(_) => Ok(Operation::Read {
                file: self.part.file,
                position: self.part.position,
                buffers: self.buffers_of(self.chain.writable(), self.part.size)?,
            }),
            Action::Write { is_durable, .. } => {
                let mut readable = self.chain.readable();
                readable.take(demand::HEADER_SIZE)?;
                Ok(Operation::Write {
                    file: self.part.file,
                    position: self.part.position,
                    buffers: self.buffers_of(readable, self.part.size)?,
                    // An overlay is durable only together with its map.
                    is_durable: is_durable && self.part.file == DiskFile::Base,
                })
            }
            Action::Discard(_) => Ok(self.clear(Clearing::Deallocate)),
            Action::WriteZeroes(_, clearing) => Ok(self.clear(clearing)),
            Action::Flush => Ok(Operation::Flush {
                file: DiskFile::Base,
            }),
        }
    }
}

/// Returns the number of writable bytes before the status.
fn size_without_status(chain: &Chain) -> Result<ByteSize, QueueError> {
    let size = chain.writable().size();
    size.checked_sub(STATUS_SIZE)
        .ok_or(QueueError::BuffersTooShort {
            needed: STATUS_SIZE,
            size,
        })
}
