//! The overlay of a device in forks, snapshots and migrations.
//!
//! A fork freezes the overlay into a layer, and gives the disk a new overlay. A snapshot copies the
//! overlay, and a migration copies it while the device is running. Most of these operations need
//! the device at rest, because its tasks own the state of the overlay while they serve the queues.

use std::fs::File;
use std::io;
use std::sync::{Arc, PoisonError};

use kiln_overlay::{ChangesSince, OverlayOutline, SnapshotBasis};

use crate::overlay_file::Lifetime;
use crate::settling::settling;
use crate::{Block, CopyGuard, Disk, DiskCopy, DiskError, DiskTransfer, NewOverlay, Settler};

/// The effect of a fork on the layers of a disk.
#[derive(Debug)]
pub enum FreezeOutcome {
    /// The overlay is empty, so the disk keeps it, and other VMs can use the layers unchanged.
    Unchanged,
    /// The overlay is a layer now, and the disk has a new one.
    Frozen {
        /// Makes the layer durable. A temporary layer has none.
        settler: Option<Box<Settler>>,
    },
}

impl Block {
    /// Freezes the overlay into a layer that other VMs can share, unless the overlay is empty. The
    /// guest then writes to the overlay `new`. The device must be at rest. This method does not
    /// wait for the storage: the returned [`Settler`] does, possibly in another process.
    ///
    /// # Errors
    ///
    /// Fails without an effect if there is no overlay, if there are too many layers, or if a system
    /// call fails.
    pub fn freeze_overlay(&self, new: NewOverlay) -> Result<FreezeOutcome, DiskError> {
        let current = self.storage();
        let overlay = current.disk.overlay().ok_or(DiskError::NotShareable)?;
        let (sender, below) = match overlay.lifetime() {
            Lifetime::Kept => {
                let (sender, below) = settling().map_err(DiskError::Pipe)?;
                (Some(sender), Some(below))
            }
            // Only the persistent layers have to become durable.
            Lifetime::Temporary => (None, overlay.below().cloned()),
        };
        let Some(disk) = current.disk.on_top(new, below)? else {
            return Ok(FreezeOutcome::Unchanged);
        };
        // The freeze cannot be undone, so all other steps that can fail precede it.
        let next = Arc::new(current.successor(disk)?);
        let settler = sender
            .map(|sender| overlay.freeze(sender))
            .transpose()?
            .map(Box::new);
        *self.storage.lock().unwrap_or_else(PoisonError::into_inner) = next;
        Ok(FreezeOutcome::Frozen { settler })
    }

    /// Replaces the lowest `count` layers with one merged layer of the same content, so that the
    /// disk can have further layers. The device must be at rest.
    ///
    /// # Errors
    ///
    /// Fails without an effect if there is no overlay, if the disk has fewer layers, if the file
    /// does not contain exactly these layers, if a sync of the overlay takes several seconds, or if
    /// a system call fails.
    pub fn use_merged_layer(&self, count: usize, merged: File) -> Result<(), DiskError> {
        let current = self.storage();
        let (disk, layers) = current.disk.with_merged_layer(count, merged)?;
        let next = Arc::new(current.successor(disk)?);
        current.finish_earlier_sync()?;
        // This is the last step that can fail.
        current.disk.hand_overlay_to(&next.disk, layers)?;
        *self.storage.lock().unwrap_or_else(PoisonError::into_inner) = next;
        Ok(())
    }

    /// Returns the disk for a process that is about to be forked, with a new overlay if this disk
    /// has one. The current overlay must be frozen or empty.
    ///
    /// # Errors
    ///
    /// Fails if the guest writes to the base, or if this process has too many open files.
    pub fn share_disk(&self, overlay: Option<NewOverlay>) -> Result<Disk, DiskError> {
        self.storage().disk.share(overlay)
    }

    /// Returns the copy of the disk for a snapshot. The device must be at rest until the copy is
    /// written.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay or too many layers.
    pub fn disk_copy(&self, basis: SnapshotBasis) -> Result<DiskCopy, DiskError> {
        self.storage().disk.copy(basis)
    }

    /// Allows the guest to run during the copy of its disk: when the device continues, writes to
    /// uncopied sectors wait until these are copied. The device must have been at rest since the
    /// creation of the copy.
    pub fn guard_copy(&self, guard: CopyGuard) {
        if let Some(overlay) = self.storage().disk.overlay() {
            overlay.guard_copy(guard);
        }
    }

    /// Describes the overlay for its copy on another host. The device can run.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay, or if the device is currently being stopped or started.
    pub fn overlay_outline(&self) -> Result<OverlayOutline, DiskError> {
        self.storage().disk.overlay_outline()
    }

    /// Starts to copy the overlay to another host. The device can run, and logs all writes until
    /// the transfer is dropped. The disk must keep its size and its layers during that time.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay, if the device is currently being stopped or started, or if
    /// the storage has lost data of the guest.
    pub fn begin_transfer(&self) -> Result<DiskTransfer, DiskError> {
        self.storage().disk.begin_transfer()
    }

    /// Checks that the overlay contains all data that the guest has written, that is, that no sync
    /// has failed. The device must be at rest.
    ///
    /// # Errors
    ///
    /// Fails if the storage has lost data.
    pub fn check_syncs(&self) -> Result<(), DiskError> {
        match self.storage().disk.overlay() {
            Some(overlay) => overlay.check_syncs(),
            None => Ok(()),
        }
    }

    /// Checks that a disk without an overlay has not lost writes of the guest, as far as the host
    /// has reported: neither a flush of the guest nor a sync of the VMM has failed.
    ///
    /// # Errors
    ///
    /// Fails if the storage has lost data.
    pub fn check_flushes(&self) -> io::Result<()> {
        let storage = self.storage();
        match storage.disk.overlay() {
            Some(_) => Ok(()),
            None => storage.disk.check_syncs(),
        }
    }

    /// Continues the change tracking from `changes`, so that the next snapshot can be incremental,
    /// or stops it. Returns the changes until now. The device must be at rest.
    #[must_use = "the changes are needed if the snapshot fails"]
    pub fn replace_changes(&self, changes: Option<ChangesSince>) -> Option<ChangesSince> {
        self.storage().disk.replace_changes(changes)
    }

    /// Reverts [`Self::replace_changes`], which returned `until_then`. The changes since then are
    /// added. If they were not tracked, all data counts as changed. The device must be at rest.
    pub fn restore_changes(&self, until_then: Option<ChangesSince>) {
        let since = self.replace_changes(None);
        let changes = until_then.zip(since).map(|(mut changes, since)| {
            changes.add(&since);
            changes
        });
        let _ = self.replace_changes(changes);
    }
}
