//! The size of the disk in an overlay, which can grow while a device uses the overlay.
//!
//! The growth extends the file and then writes the new size to the header. Neither step waits for
//! the storage. The next commit syncs the header together with the data, before it writes map pages
//! with sectors beyond the old size. After a crash of the host, the disk can therefore have its old
//! size only if the guest has not flushed any data beyond it.
//!
//! The header can become durable before the length of the file. The file is then shorter than
//! usual, but still contains the data of every sector in its map. The next opening extends it:
//! zeros are a hole, and a hole beyond the end of a file does not extend the file.

use std::fs::File;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use zerocopy::IntoBytes;

use super::{OverlayError, Storage};
use crate::header::{Header, Identity, State};
use crate::layout::Layout;

/// The size of the disk in an overlay. The device that uses the overlay observes each growth
/// through a clone of this value.
#[derive(Clone, Debug)]
pub struct OverlaySize {
    /// The layout of the file at its opening. Only the size of the disk changes afterwards.
    initial: Layout,
    /// The other contents of the header.
    identity: Identity,
    /// The current size of the disk in sectors. Relaxed ordering is sufficient, because no other
    /// memory depends on it.
    sector_count: Arc<AtomicU64>,
}

impl OverlaySize {
    /// Returns the size of an overlay with this header.
    pub(super) fn new(layout: Layout, identity: Identity) -> Self {
        Self {
            initial: layout,
            identity,
            sector_count: Arc::new(AtomicU64::new(layout.sector_count())),
        }
    }

    /// Returns the number of sectors.
    #[must_use]
    pub fn sector_count(&self) -> u64 {
        self.sector_count.load(Ordering::Relaxed)
    }

    /// Extends the disk in `file`. The new sectors are zeros. The overlay must not be frozen.
    ///
    /// # Errors
    ///
    /// Fails without an effect on the disk if it would become smaller, if the map has no space for
    /// the size, or if the file cannot be written.
    pub fn grow(&self, sector_count: u64, file: &File) -> Result<(), OverlayError> {
        let layout = self.grown_layout(sector_count)?;
        extend(file, &layout)?;
        Ok(self.adopt(&layout, file)?)
    }

    /// Extends a file that a crash of the host has left shorter than the disk requires.
    pub(super) fn complete_length(&self, file: &File) -> io::Result<()> {
        extend(file, &self.layout())
    }

    /// Returns the layout after a growth to this size.
    pub(super) fn grown_layout(&self, sector_count: u64) -> Result<Layout, OverlayError> {
        if sector_count < self.sector_count() {
            return Err(OverlayError::Shrinking);
        }
        let layout = self.initial.resized(sector_count);
        layout.ok_or_else(|| OverlayError::NoRoom {
            limit: self.initial.max_sector_count(),
        })
    }

    /// Changes the size to that of `layout`, in the header first.
    pub(super) fn adopt(&self, layout: &Layout, storage: &impl Storage) -> io::Result<()> {
        self.write_header_for(layout, storage, State::Writable)?;
        self.sector_count
            .store(layout.sector_count(), Ordering::Relaxed);
        Ok(())
    }

    /// Returns the current layout.
    pub(super) fn layout(&self) -> Layout {
        // Every size since the opening had a layout.
        let layout = self.initial.resized(self.sector_count());
        layout.unwrap_or(self.initial)
    }

    /// Returns the other contents of the header.
    pub(super) fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Writes the header with the current size.
    pub(super) fn write_header(&self, storage: &impl Storage, state: State) -> io::Result<()> {
        self.write_header_for(&self.layout(), storage, state)
    }

    /// Writes the header with this layout.
    fn write_header_for(
        &self,
        layout: &Layout,
        storage: &impl Storage,
        state: State,
    ) -> io::Result<()> {
        let header = Header::new(layout, state, &self.identity);
        storage.write(header.as_bytes(), 0)
    }
}

/// Extends a file to the size for this layout, unless it is large enough.
fn extend(file: &File, layout: &Layout) -> io::Result<()> {
    if file.metadata()?.len() < layout.file_size() {
        file.set_len(layout.file_size())?;
    }
    Ok(())
}
