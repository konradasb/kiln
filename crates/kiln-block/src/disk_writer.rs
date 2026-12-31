//! Makes the content of a disk complete and durable on the host, for a snapshot that copies its
//! files and for a restart after a power failure.
//!
//! A guest knows of writes that it has not flushed, and a restored guest assumes that they
//! succeeded. These writes must therefore be durable, or the disk is older than the memory of the
//! guest.
//!
//! The descriptors are separate from those that serve the guest: see [`Image::synced_file`].

use std::io;
use std::os::fd::AsFd;
use std::sync::Arc;

use kiln_image::{Image, SyncedFile};
use kiln_memory::JointSync;
use rustix::io::retry_on_intr;

use crate::overlay_file::OverlayFile;
use crate::settling::{Settlement, Settling};
use crate::system;

/// Writes the state that only the device knows to the files of a disk, and makes the content
/// durable.
#[derive(Clone, Debug)]
pub struct DiskWriter(pub(crate) WrittenTo);

/// The destination of a guest's writes.
#[derive(Clone, Debug)]
pub(crate) enum WrittenTo {
    /// None, or a file that is deleted with the VM.
    Nothing,
    /// The disk itself, through [`Image::synced_file`].
    Disk(Arc<SyncedFile>),
    /// An overlay.
    Overlay(Arc<OverlayFile>),
    /// The layers below an overlay, which another process makes durable after a fork.
    Layers(Settling),
}

impl DiskWriter {
    /// Returns the writer for an image that contains the writes of the guest directly.
    #[must_use]
    pub fn of_image(image: &Image) -> Self {
        let file = image.synced_file().map(Arc::clone);
        Self(file.map_or(WrittenTo::Nothing, WrittenTo::Disk))
    }

    /// Returns whether the files lack data that the guest has written. The device must be at rest.
    #[must_use]
    pub fn has_changes(&self) -> bool {
        let overlay = match &self.0 {
            // Other processes see every write to the disk itself immediately.
            WrittenTo::Nothing | WrittenTo::Disk(_) => return false,
            WrittenTo::Layers(layers) => return layers.settlement() != Settlement::Durable,
            WrittenTo::Overlay(overlay) => overlay,
        };
        let is_below_durable = overlay
            .below()
            .is_none_or(|below| below.settlement() == Settlement::Durable);
        !is_below_durable || overlay.is_behind()
    }

    /// Makes the data that the guest has written so far durable, so that a later [`Self::write`] is
    /// short. The device may run. Calls `goes_on` at intervals. After it has returned false, this
    /// method stops early, but not during a sync: the host reports a write error only once, so the
    /// result of each sync is needed.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot write. All later calls for the same disk then fail too, because
    /// the host reports lost data only once.
    pub fn write_ahead(
        &self,
        joint_sync: &mut JointSync,
        mut goes_on: impl FnMut() -> bool,
    ) -> io::Result<()> {
        let overlay = match &self.0 {
            WrittenTo::Nothing => return Ok(()),
            WrittenTo::Disk(file) => {
                return file.sync_with(|file| joint_sync.sync_during(file, &mut || _ = goes_on()));
            }
            WrittenTo::Layers(layers) => return layers.wait(goes_on).map(drop),
            WrittenTo::Overlay(overlay) => overlay,
        };
        if let Some(below) = overlay.below()
            && !below.wait(&mut goes_on)?
        {
            return Ok(());
        }
        overlay.write_ahead(joint_sync, &mut || _ = goes_on())
    }

    /// Writes the state and waits until all content is durable. The device must be at rest while
    /// `is_wanted` returns true. Afterwards the device may continue, and this method stops early.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot write, or like [`Self::write_ahead`].
    pub fn write(&self, is_wanted: impl Fn() -> bool) -> io::Result<()> {
        let overlay = match &self.0 {
            WrittenTo::Nothing => return Ok(()),
            WrittenTo::Disk(file) => {
                return file
                    .sync_with(|file| Ok(retry_on_intr(|| system::sync_data(file.as_fd()))?));
            }
            WrittenTo::Layers(layers) => return layers.wait(is_wanted).map(drop),
            WrittenTo::Overlay(overlay) => overlay,
        };
        // This wait is the longest part, and must not delay a device that is to continue.
        if let Some(below) = overlay.below()
            && !below.wait(&is_wanted)?
        {
            return Ok(());
        }
        overlay.write_known(is_wanted)
    }
}
