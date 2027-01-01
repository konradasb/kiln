//! An overlay that a live migration copies to another host.
//!
//! The sectors arrive in any order, and repeatedly if the guest has written to them again. The file
//! contains the data of all of them only at the end. Until then, its header has a state with which
//! no VM can use the file, also after a crash of the host.

use std::fs::File;
use std::io;
use std::ops::Range;

use super::size::OverlaySize;
use super::{Overlay, OverlayError, Storage};
use crate::header::{Identity, State};
use crate::layers::{ContentId, Layers};
use crate::layout::Layout;

/// The description of the overlay of a disk, with which another host creates a copy. It comes from
/// the other host, and is untrusted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OverlayOutline {
    /// The size of the disk in sectors.
    pub sector_count: u64,
    /// The size of the base in sectors.
    pub base_sector_count: u64,
    /// The ID of the contents of the listed layers, or 0 for the base.
    pub below: u128,
}

/// An overlay whose content is still arriving.
#[derive(Debug)]
pub struct ReceivedOverlay(Overlay);

impl Overlay {
    /// Describes the overlay for its copy on another host. The copy contains all sectors above the
    /// lowest `listed_count` layers.
    #[must_use]
    pub fn outline(&self, listed_count: usize) -> OverlayOutline {
        OverlayOutline {
            sector_count: self.size.sector_count(),
            base_sector_count: self.layers.base_sector_count(),
            below: u128::from_be_bytes(self.layers.id_of_lowest(listed_count).0),
        }
    }
}

impl ReceivedOverlay {
    /// Creates the overlay in an empty file, above the layers on this host. On return, the state of
    /// the file is durable.
    ///
    /// # Errors
    ///
    /// Fails if the base has another size than on the other host, if the layers have another
    /// content, if the size of the disk is invalid, or if the file cannot be written.
    pub fn create(
        file: &File,
        outline: &OverlayOutline,
        layers: Layers,
    ) -> Result<Self, OverlayError> {
        let identity = Identity {
            base_sector_count: outline.base_sector_count,
            id: ContentId::random()?,
            below: ContentId(outline.below.to_be_bytes()),
        };
        layers.check_base(&identity)?;
        let layout = Layout::growable(outline.sector_count).ok_or(OverlayError::DiskTooLarge)?;
        layers.check_below(&layout, &identity)?;
        let overlay = Overlay::with_size(OverlaySize::new(layout, identity), layers);
        file.set_len(layout.file_size())?;
        overlay.size.write_header(file, State::Incomplete)?;
        file.sync()?;
        Ok(Self(overlay))
    }

    /// Returns the size of the disk in sectors. All sectors in calls of the other methods must be
    /// below this number.
    #[must_use]
    pub fn sector_count(&self) -> u64 {
        self.0.size.sector_count()
    }

    /// Returns the position of the data of a sector. Consecutive sectors have consecutive
    /// positions.
    #[must_use]
    pub fn data_position(&self, sector: u64) -> u64 {
        self.0.size.layout().data_position(sector)
    }

    /// Returns whether the overlay contains one of these sectors. The file has a hole in place of
    /// the others.
    #[must_use]
    pub fn contains_any(&self, sectors: Range<u64>) -> bool {
        let stretch = self.0.map.stretch(sectors.clone());
        stretch.is_present || stretch.end < sectors.end
    }

    /// Records that the data of these sectors was written.
    pub fn insert(&mut self, sectors: Range<u64>) {
        self.0.insert(sectors);
    }

    /// Makes all inserted sectors durable, and waits for the storage. The overlay stays incomplete.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written or synced, or if a previous sync failed.
    pub fn commit(&mut self, file: &File) -> io::Result<()> {
        self.0.commit(file)
    }

    /// Completes the overlay. On return, a VM can use it, and all of its content is durable.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written or synced, or if a previous sync failed. The overlay is
    /// then unusable.
    pub fn complete(&mut self, file: &File) -> io::Result<()> {
        self.complete_in(file)
    }

    /// Implements [`Self::complete`] for any storage.
    pub(super) fn complete_in(&mut self, storage: &impl Storage) -> io::Result<()> {
        // The new state must not become durable before the data and the map.
        self.0.commit_to(storage)?;
        self.0.size.write_header(storage, State::Writable)?;
        storage.sync()
    }

    /// Makes a complete overlay unusable, because the VM stays on the other host. This is durable
    /// on return. No VM may use the file.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written or synced.
    pub fn revoke(&self, file: &File) -> io::Result<()> {
        self.revoke_in(file)
    }

    /// Implements [`Self::revoke`] for any storage.
    pub(super) fn revoke_in(&self, storage: &impl Storage) -> io::Result<()> {
        self.0.size.write_header(storage, State::Incomplete)?;
        storage.sync()
    }
}

#[cfg(test)]
mod tests;
