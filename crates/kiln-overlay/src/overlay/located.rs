//! Sectors to copy from the overlay and the layers of a disk.

use std::ops::Range;

use super::{Overlay, Place};
use crate::sector_map::SectorMap;

/// Consecutive sectors to copy from one location.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Piece {
    /// The sectors.
    pub sectors: Range<u64>,
    /// The location of their data.
    pub place: Place,
}

/// Sectors of a disk, with the state of the disk that locates their data.
#[derive(Debug)]
pub struct LocatedSectors {
    /// The sectors.
    pub(super) sectors: SectorMap,
    /// The state of the disk at the time of the copy.
    pub(super) source: Overlay,
}

impl LocatedSectors {
    /// Returns these sectors of a disk in this state.
    pub(super) fn new(sectors: SectorMap, source: Overlay) -> Self {
        Self { sectors, source }
    }

    /// Returns the number of sectors.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.sectors.count()
    }

    /// Returns the next sectors to copy, starting at `from`.
    #[must_use]
    pub fn next_piece(&self, from: u64) -> Option<Piece> {
        let sectors = self.sectors.next_run(from)?;
        let run = self.source.run(sectors.clone());
        Some(Piece {
            sectors: sectors.start..run.end,
            place: run.place,
        })
    }

    /// Returns the position of the data of a sector in the file of its location, unless no file
    /// contains the sector.
    #[must_use]
    pub fn source_position(&self, place: Place, sector: u64) -> Option<u64> {
        self.source.data_position(place, sector)
    }
}
