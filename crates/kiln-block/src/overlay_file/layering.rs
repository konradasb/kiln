//! The layers below an overlay, and the overlay as a layer of others.

use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use kiln_image::{ImageAccess, lock};
use kiln_overlay::Layers;

use super::{Lifetime, NewOverlay, OverlayFile, record_failed_sync};
use crate::DiskError;
use crate::settling::{Settler, SettlingSender};

impl OverlayFile {
    /// Returns the layers for an overlay on top of this one, and the file of the highest layer.
    /// Returns nothing if this overlay is empty, because the layers below are then sufficient.
    ///
    /// # Errors
    ///
    /// Fails if a driver uses the disk, or if there are too many layers.
    pub(crate) fn as_layer(&self) -> Result<Option<(Layers, Arc<File>)>, DiskError> {
        let spare = self.spare();
        let overlay = spare.as_ref().ok_or(DiskError::NotShareable)?;
        if overlay.is_empty() {
            return Ok(None);
        }
        let layers = overlay.to_layers()?;
        Ok(Some((layers, Arc::clone(&self.file.readable))))
    }

    /// Returns the layers below this overlay, which must be empty.
    ///
    /// # Errors
    ///
    /// Fails if the overlay is not empty, or if a driver uses the disk.
    pub(crate) fn layers(&self) -> Result<Layers, DiskError> {
        let spare = self.spare();
        let empty = spare.as_ref().filter(|overlay| overlay.is_empty());
        let overlay = empty.ok_or(DiskError::NotShareable)?;
        Ok(overlay.layers().clone())
    }

    /// Returns the layers below this overlay without the lowest `count` ones.
    ///
    /// # Errors
    ///
    /// Fails if a driver uses the disk.
    pub(crate) fn layers_above_lowest(&self, count: usize) -> Result<Layers, DiskError> {
        let spare = self.spare();
        let overlay = spare.as_ref().ok_or(DiskError::Busy)?;
        Ok(overlay.layers().above_lowest(count))
    }

    /// Returns the layers below this overlay with the lowest `count` ones replaced by a merged
    /// layer.
    ///
    /// # Errors
    ///
    /// Fails if a driver uses the disk, or if the file does not contain exactly these layers.
    pub(crate) fn layers_with_merged(
        &self,
        count: usize,
        merged: &File,
    ) -> Result<Layers, DiskError> {
        let spare = self.spare();
        let overlay = spare.as_ref().ok_or(DiskError::Busy)?;
        Ok(overlay.layers().with_lowest_merged(count, merged)?)
    }

    /// Replaces the layers below this overlay with others that have the same content.
    ///
    /// # Errors
    ///
    /// Fails without an effect if a driver uses the disk, or if the content differs.
    pub(crate) fn replace_layers(&self, layers: Layers) -> Result<(), DiskError> {
        let mut spare = self.spare();
        let overlay = spare.as_mut().ok_or(DiskError::Busy)?;
        Ok(overlay.replace_layers(layers)?)
    }

    /// Checks that a new overlay can be on top of this one.
    ///
    /// # Errors
    ///
    /// Fails if the new overlay has a longer lifetime.
    pub(crate) fn check_on_top(&self, new: &NewOverlay) -> Result<(), DiskError> {
        match (self.lifetime, new.location.lifetime()) {
            (Lifetime::Temporary, Lifetime::Kept) => Err(DiskError::KeptOnTemporary),
            _ => Ok(()),
        }
    }

    /// Ends all writes to the overlay, and returns the [`Settler`] that makes it durable and
    /// reports this through `sender`. Other processes may read the overlay from now on.
    ///
    /// # Errors
    ///
    /// Fails if the frozen state cannot be written, or if a driver uses the disk. The overlay then
    /// stays writable.
    pub(crate) fn freeze(&self, sender: SettlingSender) -> Result<Settler, DiskError> {
        let mut spare = self.spare();
        let overlay = spare.as_ref().ok_or(DiskError::NotShareable)?;
        let begun = overlay.begin_freeze(&self.file.writable);
        begun.map_err(|error| DiskError::Overlay(error.into()))?;
        let mut overlay = spare.take().ok_or(DiskError::NotShareable)?;
        let has_earlier_sync = self.has_earlier_sync();
        if has_earlier_sync && self.has_failed_sync.load(Ordering::Relaxed) {
            // Neither descriptor may report the errors of the data so far.
            record_failed_sync(&mut overlay);
        }
        // Only the writable descriptor has a lock, and it will be closed.
        for file in [&self.file.writable, &self.file.readable] {
            if let Err(error) = lock(file, ImageAccess::ReadOnly) {
                log::warn!("cannot lock a frozen overlay: {error}");
            }
        }
        self.is_frozen.store(true, Ordering::Relaxed);
        Ok(Settler {
            overlay,
            file: Arc::clone(&self.file.writable),
            checked: has_earlier_sync.then(|| Arc::clone(&self.file.readable)),
            below: self.below.clone(),
            sender,
        })
    }
}
