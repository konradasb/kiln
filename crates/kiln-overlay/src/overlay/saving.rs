//! Disk layers in snapshots.
//!
//! The spec of a VM lists the lowest layers of a disk. The files of these layers and of the base
//! remain in place. A full snapshot contains all sectors above the listed layers, so it depends on
//! no other files. An incremental snapshot contains only the sectors written since the previous
//! snapshot. The length of such a chain is limited, because the number of layers of a disk is
//! limited.
//!
//! A separate map tracks the sectors written since the previous snapshot. The map of the overlay is
//! not sufficient, because it does not change when a sector is overwritten.

use std::fs::File;
use std::io;
use std::ops::Range;

use zerocopy::IntoBytes;

use super::uncopied::UncopiedSectors;
use super::{Overlay, OverlayError, OverlaySize, Place, Storage};
use crate::commit::Committer;
use crate::header::{Header, Identity, State};
use crate::layers::{ContentId, MAX_LAYERS};
use crate::layout::Layout;
use crate::sector_map::SectorMap;

/// The maximum number of layers of a disk in a chain of snapshots. The remaining layers are left
/// for forks of a restored VM.
const MAX_CHAIN: usize = MAX_LAYERS / 2;

/// The basis of a disk snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotBasis {
    /// The base and the listed layers, for a full snapshot.
    ListedLayers,
    /// The last snapshot, if the changes since then are known.
    LastSnapshot,
}

/// The part of a disk in a snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SavedPart {
    /// All sectors above the listed layers.
    Full,
    /// The sectors written since the last snapshot.
    Changes,
    /// No sectors, because the disk has not changed since the last snapshot.
    Nothing,
}

/// The changes to a disk since its last snapshot.
#[derive(Clone, Debug)]
pub struct ChangesSince {
    /// The ID of the disk contents at the last snapshot, which is also the ID of its layer.
    saved: ContentId,
    /// The ID of the contents of the listed layers at the start of the chain.
    listed: ContentId,
    /// The number of layers in the chain.
    chain_length: usize,
    /// The size of the disk at the last snapshot, in sectors.
    sector_count: u64,
    /// The sectors that were written, or may have been modified by a failed write.
    pub(super) sectors: SectorMap,
}

/// Consecutive sectors to copy from one location.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Piece {
    /// The sectors.
    pub sectors: Range<u64>,
    /// The location of their data.
    pub place: Place,
}

/// The plan of a layer for a snapshot. During the copy, the guest must not overwrite the sectors in
/// [`Self::uncopied_sectors`]. All other writes are safe.
#[derive(Debug)]
pub struct SnapshotLayer {
    /// The part of the disk in the layer.
    part: SavedPart,
    /// The sectors in the layer.
    sectors: SectorMap,
    /// The state of the disk at the time of the snapshot, which locates the data.
    source: Overlay,
    /// The layout of the file. A layer never grows, so it has no reserve.
    layout: Layout,
    /// The other contents of the header.
    identity: Identity,
    /// The initial state of the change tracking after the snapshot.
    changes: ChangesSince,
}

impl ChangesSince {
    /// Adds the sectors written after a later, failed snapshot. The next snapshot then builds on
    /// the same snapshot as the failed one.
    pub fn add(&mut self, later: &Self) {
        self.sectors.insert_all(&later.sectors);
    }
}

impl Overlay {
    /// Records a failed write. The write may have modified some of the sectors that the overlay
    /// already contained, so the next snapshot must include them.
    pub fn note_failed_write(&mut self, sectors: Range<u64>) {
        let Some(changes) = &mut self.changes else {
            return;
        };
        let end = sectors.end.min(self.size.sector_count());
        let mut next = sectors.start;
        while next < end {
            let stretch = self.map.stretch(next..end);
            if stretch.is_present {
                changes.sectors.insert(next..stretch.end);
            }
            next = stretch.end;
        }
    }

    /// Returns the changes since the last snapshot, if they are tracked.
    #[must_use]
    pub fn changes(&self) -> Option<&ChangesSince> {
        self.changes.as_deref()
    }

    /// Replaces the state of the change tracking. `None` disables it.
    pub fn set_changes(&mut self, changes: Option<ChangesSince>) {
        self.changes = changes.map(Box::new);
    }

    /// Plans the layer of the disk for a snapshot. `listed_count` is the number of layers in the
    /// spec of the VM.
    ///
    /// # Errors
    ///
    /// Fails if the disk would have too many layers, or if the host cannot generate a random ID.
    pub fn snapshot_layer(
        &self,
        listed_count: usize,
        basis: SnapshotBasis,
    ) -> Result<SnapshotLayer, OverlayError> {
        if listed_count >= MAX_LAYERS {
            return Err(OverlayError::TooManyLayers);
        }
        let current = self.size.layout();
        let sector_count = current.sector_count();
        let layout = Layout::compact(sector_count).ok_or(OverlayError::DiskTooLarge)?;
        let listed = self.layers.id_of_lowest(listed_count);
        let last = match basis {
            SnapshotBasis::LastSnapshot => self.changes(),
            SnapshotBasis::ListedLayers => None,
        };
        // If the listed layers have changed, the layers of the last snapshot do not match any more,
        // and a new chain begins.
        let last = last.filter(|last| last.listed == listed && last.saved != listed);
        let id = ContentId::random()?;
        let has_room = |last: &&ChangesSince| {
            last.chain_length < MAX_CHAIN
                && last.chain_length.saturating_add(listed_count) < MAX_LAYERS
        };
        let (part, sectors, below, saved, chain_length) = match last {
            Some(last) if last.sectors.is_empty() && last.sector_count == sector_count => {
                let nothing = SectorMap::default();
                let length = last.chain_length;
                (SavedPart::Nothing, nothing, last.saved, last.saved, length)
            }
            Some(last) if has_room(&last) => {
                let length = last.chain_length.saturating_add(1);
                (
                    SavedPart::Changes,
                    last.sectors.clone(),
                    last.saved,
                    id,
                    length,
                )
            }
            _ => (SavedPart::Full, self.above(listed_count), listed, id, 1),
        };
        Ok(SnapshotLayer {
            part,
            sectors,
            source: Self {
                // The disk can grow during the copy.
                size: OverlaySize::new(current, *self.size.identity()),
                layers: self.layers.clone(),
                map: self.map.clone(),
                committer: Committer::default(),
                changes: None,
            },
            layout,
            identity: Identity {
                base_sector_count: self.layers.base_sector_count(),
                id,
                below,
            },
            changes: ChangesSince {
                saved,
                listed,
                chain_length,
                sector_count,
                sectors: SectorMap::default(),
            },
        })
    }

    /// Starts the change tracking of a restored disk. All layers above the lowest `listed_count`
    /// ones come from the chain of the snapshot.
    pub fn count_changes_since_restore(&mut self, listed_count: usize) {
        let changes = ChangesSince {
            saved: self.layers.id(),
            listed: self.layers.id_of_lowest(listed_count),
            chain_length: self.layers.count().saturating_sub(listed_count),
            sector_count: self.layers.sector_count(),
            sectors: SectorMap::default(),
        };
        self.set_changes(Some(changes));
    }

    /// Returns the sectors above the lowest `layer_count` layers.
    fn above(&self, layer_count: usize) -> SectorMap {
        let mut sectors = self.map.clone();
        for map in self.layers.maps().skip(layer_count) {
            sectors.insert_all(map);
        }
        sectors
    }
}

impl SnapshotLayer {
    /// Returns the part of the disk in the layer.
    #[must_use]
    pub fn part(&self) -> SavedPart {
        self.part
    }

    /// Returns the number of sectors to copy.
    #[must_use]
    pub fn sector_count(&self) -> u64 {
        self.sectors.count()
    }

    /// Returns the state of the change tracking for the disk after the snapshot.
    #[must_use]
    pub fn changes_afterwards(&self) -> ChangesSince {
        self.changes.clone()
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

    /// Returns the sectors of the layer whose data is in the overlay itself. The guest overwrites
    /// only those in place. The files of the layers below never change.
    #[must_use]
    pub fn uncopied_sectors(&self) -> UncopiedSectors {
        UncopiedSectors::new(self.sectors.intersection(&self.source.map))
    }

    /// Returns the position of the data of a sector in the file of its location, unless no file
    /// contains the sector.
    #[must_use]
    pub fn source_position(&self, place: Place, sector: u64) -> Option<u64> {
        self.source.data_position(place, sector)
    }

    /// Returns the position of the data of a sector in the file of the layer. Consecutive sectors
    /// have consecutive positions.
    #[must_use]
    pub fn data_position(&self, sector: u64) -> u64 {
        self.layout.data_position(sector)
    }

    /// Returns the size of the layer file.
    #[must_use]
    pub fn file_size(&self) -> u64 {
        self.layout.file_size()
    }

    /// Passes the header and the map pages of the layer to `write`, with their positions in the
    /// file. The positions are ascending, and before the data.
    ///
    /// # Errors
    ///
    /// Fails if `write` does.
    pub fn write_metadata(
        &self,
        mut write: impl FnMut(u64, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let header = Header::new(&self.layout, State::Frozen, &self.identity);
        write(0, header.as_bytes())?;
        for (index, page) in self.sectors.pages() {
            write(Layout::page_position(index), page.as_bytes())?;
        }
        Ok(())
    }

    /// Writes the header and the map after all pieces were copied, and waits until the file is
    /// durable. After a crash of the host during this function, the file may look like a valid
    /// layer but lack data. The caller must therefore record the completion elsewhere afterwards.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written or synced.
    pub fn complete(&self, file: &File) -> io::Result<()> {
        file.set_len(self.file_size())?;
        self.write_metadata(|position, bytes| file.write(bytes, position))?;
        file.sync()
    }
}

#[cfg(test)]
mod tests;
