//! The location of the data of a request in the files of a disk.
//!
//! The kernel processes a request in parts, because an overlay can have the data in several places.

use std::ops::Range;

use kiln_memory::GuestMemory;
use kiln_overlay::{Overlay, Place};
use kiln_units::ByteSize;
use kiln_virtio::QueueError;

use super::{Action, Request};
use crate::disk::SECTOR_SIZE;
use crate::disk_file::DiskFile;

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
pub(super) struct FilePart {
    /// The file.
    pub(super) file: DiskFile,
    /// The position in the file.
    pub(super) position: u64,
    /// The size in bytes.
    pub(super) size: ByteSize,
}

/// The location of the next part of a request.
#[derive(Clone, Copy, Debug)]
pub(super) enum Part {
    /// The part is in a file, and the request contains its position.
    InFile,
    /// This number of bytes is in no file, because it is beyond the end of the base and was never
    /// written. The bytes are zeros.
    Zeros(ByteSize),
    /// This number of bytes is not discarded, because it is not in the overlay.
    Kept(ByteSize),
}

/// A range of a disk in bytes.
#[derive(Clone, Copy, Debug)]
pub(super) struct DataRange {
    /// The start.
    pub(super) position: u64,
    /// The length.
    pub(super) size: ByteSize,
}

impl DataRange {
    /// Returns the sectors that contain the range.
    pub(super) fn sectors(self) -> Range<u64> {
        let end = self.position.saturating_add(self.size.as_u64());
        self.position / SECTOR_SIZE..end.div_ceil(SECTOR_SIZE)
    }

    /// Returns the position in a raw file.
    pub(super) fn in_file(self, file: DiskFile) -> FilePart {
        FilePart {
            file,
            position: self.position,
            size: self.size,
        }
    }

    /// Returns the position in the file of `place`, unless no file contains the range.
    pub(super) fn in_place(self, overlay: &Overlay, place: Place) -> Option<FilePart> {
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

impl Request {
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
    pub(super) fn rest_of(&self, range: DataRange) -> DataRange {
        DataRange {
            position: range.position.saturating_add(self.done.as_u64()),
            size: range.size.checked_sub(self.done).unwrap_or(ByteSize::ZERO),
        }
    }

    /// Determines the location of the next part.
    pub(super) fn locate_part(&mut self, overlay: Option<&Overlay>) -> Part {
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
}
