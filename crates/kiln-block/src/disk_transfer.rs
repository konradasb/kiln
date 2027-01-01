//! Copies the overlay of a disk to another host while the guest writes to it.
//!
//! A migration copies the disk in several passes, like the guest memory. Each pass contains the
//! sectors that were written since the start of the previous one. Unlike the copy for a snapshot,
//! no write of the guest waits, because the destination needs only the last content.

use std::io;
use std::ops::ControlFlow;

use kiln_overlay::{LocatedSectors, SECTOR_SIZE, SectorTransfer};

use crate::disk_source::DiskSource;

/// The transfer of a disk with an overlay. The device logs the writes of the guest until the
/// transfer is dropped.
#[derive(Debug)]
pub struct DiskTransfer {
    /// The sectors to copy.
    sectors: SectorTransfer,
    /// The files that contain them.
    source: DiskSource,
}

/// A pass of a transfer.
#[derive(Debug)]
pub struct DiskPass {
    /// The sectors to copy.
    sectors: LocatedSectors,
    /// The files that contain them.
    source: DiskSource,
}

impl DiskTransfer {
    /// Returns the transfer of these sectors.
    pub(crate) fn new(sectors: SectorTransfer, source: DiskSource) -> Self {
        Self { sectors, source }
    }

    /// Adds the sectors that the guest has written since the last call to the next pass. If the
    /// device is at rest, no write is missing afterwards.
    pub fn note_written(&mut self) {
        self.sectors.note_written();
    }

    /// Returns the size of the next pass in bytes.
    #[must_use]
    pub fn remaining(&self) -> u64 {
        self.sectors.remaining_count().saturating_mul(SECTOR_SIZE)
    }

    /// Begins the next pass. The first one contains all sectors above the layers in the spec.
    #[must_use = "the sectors must be copied"]
    pub fn begin_pass(&mut self) -> DiskPass {
        DiskPass {
            sectors: self.sectors.take_remaining(),
            source: self.source.clone(),
        }
    }
}

impl DiskPass {
    /// Returns the number of bytes to copy.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.sectors.count().saturating_mul(SECTOR_SIZE)
    }

    /// Passes the sectors to `write` in parts of at most 1 MiB, each with its first sector. The
    /// sectors increase. Before each piece of at most 16 MiB, this method calls `goes_on` with the
    /// size of the piece in bytes, and stops if it returns `false`.
    ///
    /// The guest can run. If it writes to a sector at the same time, the part contains any mixture
    /// of the old and the new data, and the next pass contains the sector again.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read, if the storage has lost data, or if `write` fails.
    pub fn read(
        &self,
        goes_on: impl FnMut(u64) -> bool,
        write: impl FnMut(u64, &[u8]) -> io::Result<()>,
    ) -> io::Result<ControlFlow<()>> {
        self.source.read(&self.sectors, goes_on, write)
    }
}
