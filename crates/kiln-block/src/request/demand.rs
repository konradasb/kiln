//! Parsing and validation of a driver's requests.

use kiln_image::ImageAccess;
use kiln_memory::GuestMemory;
use kiln_units::ByteSize;
use kiln_virtio::{Buffers, Chain, QueueError};
use zerocopy::{FromBytes, IntoBytes};

use super::{Action, Answer, DataRange, FilePart, Request, Status, size_without_status};
use crate::disk::{Disk, SECTOR_SIZE};
use crate::disk_ring::DiskFile;
use crate::ring::Clearing;

/// The size of the serial number.
const ID_SIZE: usize = 20;

/// The maximum number of sectors in a discard or write-zeroes request: 128 MiB.
pub(crate) const MAX_CLEARED_SECTORS: u32 = 1 << 18;

/// The header of a request.
#[derive(Clone, Copy, Debug, FromBytes, IntoBytes)]
#[repr(C)]
struct Header {
    /// The operation.
    kind: u32,
    /// Reserved.
    reserved: u32,
    /// The first sector.
    sector: u64,
}

/// The size of the header.
pub(super) const HEADER_SIZE: ByteSize = ByteSize::from_usize(size_of::<Header>());

impl Header {
    /// Read from the disk.
    const READ: u32 = 0;
    /// Write to the disk.
    const WRITE: u32 = 1;
    /// Flush.
    const FLUSH: u32 = 4;
    /// Return the serial number.
    const READ_ID: u32 = 8;
    /// Discard sectors.
    const DISCARD: u32 = 11;
    /// Write zeros without a buffer.
    const WRITE_ZEROES: u32 = 13;
}

/// The data of a discard or write-zeroes request.
#[derive(Clone, Copy, Debug, FromBytes, IntoBytes)]
#[repr(C)]
struct Segment {
    /// The first sector.
    sector: u64,
    /// The number of sectors.
    sector_count: u32,
    /// The flags.
    flags: u32,
}

impl Segment {
    /// Write-zeroes may deallocate the sectors.
    const UNMAP: u32 = 1;
}

/// The processing that a chain requires.
#[derive(Debug)]
pub(crate) enum Demand {
    /// Submit the request to the kernel, and complete it afterwards.
    Submit(Request),
    /// Complete the chain immediately.
    Answer(Answer),
}

impl Demand {
    /// Parses a chain. `is_write_through` applies to a driver that cannot request a flush.
    ///
    /// # Errors
    ///
    /// Fails if the chain is too small for the header or the status, because the driver cannot
    /// receive a response then.
    pub(crate) fn new(
        memory: &GuestMemory,
        chain: Chain,
        disk: &Disk,
        is_write_through: bool,
    ) -> Result<Self, QueueError> {
        let mut readable = chain.readable();
        let header: Header = readable.read(memory)?;
        let mut writable = chain.writable();
        let writable = writable.take(size_without_status(&chain)?)?;
        let range = |size| data_range(header.sector, size, disk.sector_count());
        let action = match header.kind {
            Header::READ => range(writable.size())
                .map(Action::Read)
                .ok_or(Status::Invalid),
            Header::WRITE | Header::DISCARD | Header::WRITE_ZEROES
                if disk.access() == ImageAccess::ReadOnly =>
            {
                Err(Status::Invalid)
            }
            Header::WRITE => range(readable.size())
                .map(|range| Action::Write {
                    range,
                    is_durable: is_write_through,
                })
                .ok_or(Status::Invalid),
            Header::DISCARD => segment_range(memory, readable, disk)?.and_then(discard),
            // `fallocate` does not make the zeros durable.
            Header::WRITE_ZEROES if is_write_through => Err(Status::Unsupported),
            Header::WRITE_ZEROES => segment_range(memory, readable, disk)?.and_then(write_zeroes),
            Header::FLUSH => Ok(Action::Flush),
            Header::READ_ID => {
                let size = write_id(memory, writable, disk.id())?;
                return Ok(Self::answer(chain, Status::Done, size));
            }
            _ => Err(Status::Unsupported),
        };
        let action = match action {
            Ok(action) => action,
            Err(status) => return Ok(Self::answer(chain, status, 0)),
        };
        let request = Request {
            chain,
            action,
            done: ByteSize::ZERO,
            part: FilePart {
                file: DiskFile::Base,
                position: 0,
                size: ByteSize::ZERO,
            },
            announced: None,
        };
        let range = action.range();
        if range.is_some_and(|range| range.size == ByteSize::ZERO) {
            return Ok(Self::Answer(request.into_answer(Status::Done)));
        }
        Ok(Self::Submit(request))
    }

    /// Returns a response that does not require the kernel.
    fn answer(chain: Chain, status: Status, data_size: u32) -> Self {
        Self::Answer(Answer {
            chain,
            status,
            operation: None,
            data_size,
        })
    }
}

/// Returns a range of a disk with this number of sectors, if it consists of existing whole sectors.
fn data_range(sector: u64, size: ByteSize, sector_count: u64) -> Option<DataRange> {
    let count = size.as_u64() / SECTOR_SIZE;
    let end = sector.checked_add(count)?;
    let is_whole = size.as_u64().is_multiple_of(SECTOR_SIZE);
    (is_whole && end <= sector_count).then_some(DataRange {
        position: sector.checked_mul(SECTOR_SIZE)?,
        size,
    })
}

/// Returns the range of a discard or write-zeroes request and its flags, or the status of an
/// invalid request. The driver may send only one segment.
fn segment_range(
    memory: &GuestMemory,
    mut readable: Buffers<'_>,
    disk: &Disk,
) -> Result<Result<(DataRange, u32), Status>, QueueError> {
    if readable.size() != ByteSize::from_usize(size_of::<Segment>()) {
        return Ok(Err(Status::Invalid));
    }
    let segment: Segment = readable.read(memory)?;
    if segment.sector_count > MAX_CLEARED_SECTORS {
        return Ok(Err(Status::Invalid));
    }
    let size = u64::from(segment.sector_count).saturating_mul(SECTOR_SIZE);
    let range = data_range(
        segment.sector,
        ByteSize::from_bytes(size),
        disk.sector_count(),
    );
    Ok(range
        .map(|range| (range, segment.flags))
        .ok_or(Status::Invalid))
}

/// Returns the action of a discard request. It permits no flags.
fn discard((range, flags): (DataRange, u32)) -> Result<Action, Status> {
    if flags == 0 {
        Ok(Action::Discard(range))
    } else {
        Err(Status::Unsupported)
    }
}

/// Returns the action of a write-zeroes request.
fn write_zeroes((range, flags): (DataRange, u32)) -> Result<Action, Status> {
    match flags {
        0 => Ok(Action::WriteZeroes(range, Clearing::Keep)),
        Segment::UNMAP => Ok(Action::WriteZeroes(range, Clearing::Deallocate)),
        _ => Err(Status::Unsupported),
    }
}

/// Writes the serial number, truncated to the available space, and returns the number of bytes. A
/// shorter serial number is padded with zeros.
fn write_id(memory: &GuestMemory, mut buffers: Buffers<'_>, id: &str) -> Result<u32, QueueError> {
    let mut count = 0_u32;
    let bytes = id.bytes().chain(std::iter::repeat(0)).take(ID_SIZE);
    for byte in bytes {
        if buffers.size() == ByteSize::ZERO {
            break;
        }
        buffers.write(memory, &byte)?;
        count = count.saturating_add(1);
    }
    Ok(count)
}

#[cfg(kani)]
mod proofs;
