//! The sizes of a VM's disks, which can change while the VM is running.
//!
//! A disk has the size of its file or block device, or the size in its overlay. The spec contains
//! at most a minimum, so the two cannot contradict each other when the VM is started again.

use std::sync::Arc;

use kiln_block::{Block, DiskError, OverlayError};
use kiln_error_codes::ErrorCode;
use kiln_units::ByteSize;
use thiserror::Error;

use super::{Phase, Vm};
use crate::machine::code_of_disk_error;

/// The reason why a disk cannot be resized.
#[derive(Debug, Error)]
pub enum ResizeDiskError {
    /// The disk does not exist.
    #[error("the VM has no disk `{id}`; its disks: {known}")]
    NoDisk {
        /// The requested ID.
        id: String,
        /// The existing IDs.
        known: String,
    },
    /// A snapshot is in progress, and the new size would contradict it.
    #[error("a snapshot of the VM is in progress")]
    SnapshotInProgress,
    /// The machine no longer exists, and neither do its disks.
    #[error("the VM has stopped, and its machine no longer exists")]
    MachineGone,
    /// The disk does not support this size.
    #[error("cannot resize the disk `{id}`: {source}")]
    Disk {
        /// The ID of the disk.
        id: String,
        /// The cause.
        source: DiskError,
    },
}

impl ResizeDiskError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NoDisk { .. } => ErrorCode::InvalidValue,
            Self::SnapshotInProgress => ErrorCode::SnapshotInProgress,
            Self::MachineGone => ErrorCode::StateNotAllowed,
            Self::Disk { source, .. } => code_of_disk_error(source),
        }
    }

    /// Returns the fix, if there is a specific one.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        let Self::Disk { source, .. } = self else {
            return None;
        };
        match source {
            DiskError::Overlay(OverlayError::Shrinking) => Some(
                "specify a size above the current one; to return the space of deleted files to \
                 the host, run `fstrim` in the guest"
                    .to_owned(),
            ),
            DiskError::OtherSize {
                place,
                actual,
                wanted,
            } if wanted < actual => Some(format!(
                "reduce the file system in the guest, then the {place}, and then repeat the \
                 request; Kiln does not shrink a {place}, because this could destroy data"
            )),
            DiskError::OtherSize { place, .. } => Some(format!(
                "enlarge the {place} first, and then repeat the request"
            )),
            _ => None,
        }
    }
}

impl Vm {
    /// Changes the size of a disk, and notifies the guest. A disk with an overlay can only grow.
    ///
    /// Without an overlay, a smaller file is extended if the guest can write to the disk.
    /// Otherwise, the file or the block device must already have the new size. Kiln never shrinks a
    /// file, because this would destroy data.
    ///
    /// # Errors
    ///
    /// Fails without any change if the disk does not exist or does not support this size.
    pub fn resize_disk(&mut self, id: &str, size: ByteSize) -> Result<(), ResizeDiskError> {
        if self.is_being_saved() {
            return Err(ResizeDiskError::SnapshotInProgress);
        }
        let disks = self.disks().ok_or(ResizeDiskError::MachineGone)?;
        let position = self.disk_ids().position(|known| known == id);
        let disk = position.and_then(|position| disks.get(position));
        let disk = disk.ok_or_else(|| self.no_disk(id))?;
        disk.resize(size).map_err(|source| ResizeDiskError::Disk {
            id: id.to_owned(),
            source,
        })
    }

    /// Returns the IDs and the current sizes of all disks, unless the machine has been dropped.
    pub fn disk_sizes(&self) -> impl Iterator<Item = (&str, ByteSize)> {
        let planned = match &self.phase {
            Phase::Planned(machine) => Some(machine.disk_sizes()),
            _ => None,
        };
        let sizes = self.disks().unwrap_or_default().iter();
        let sizes = sizes.map(|disk| disk.size());
        self.disk_ids()
            .zip(planned.into_iter().flatten().chain(sizes))
    }

    /// Returns the IDs of the disks, in the order of the spec.
    pub(super) fn disk_ids(&self) -> impl Iterator<Item = &str> {
        // The constructors ensure that every disk has an ID.
        let disks = self.spec.disks.iter();
        disks.map(|disk| disk.id.as_deref().unwrap_or_default())
    }

    /// Returns the disks, in the order of the spec, unless the machine has been dropped.
    fn disks(&self) -> Option<&[Arc<Block>]> {
        self.parts().map(|parts| &*parts.io_devices().disks)
    }

    /// Returns the error for an unknown disk.
    fn no_disk(&self, id: &str) -> ResizeDiskError {
        ResizeDiskError::NoDisk {
            id: id.to_owned(),
            known: super::list_of_ids(self.disk_ids()),
        }
    }
}

#[cfg(test)]
mod tests {
    use kiln_image::ImagePlace;

    use super::*;

    #[test]
    fn a_refused_size_has_a_fix() {
        let fix = |source| {
            let id = "disk0".to_owned();
            ResizeDiskError::Disk { id, source }.fix()
        };
        let other = |place, actual, wanted| {
            fix(DiskError::OtherSize {
                place,
                actual: ByteSize::from_bytes(actual),
                wanted: ByteSize::from_bytes(wanted),
            })
            .unwrap()
        };
        let shrinking = other(ImagePlace::File, 1024, 512);
        assert!(shrinking.contains("does not shrink a file"), "{shrinking}");
        let growing = other(ImagePlace::BlockDevice, 512, 1024);
        assert!(growing.starts_with("enlarge the block device"), "{growing}");
        let overlay = fix(OverlayError::Shrinking.into()).unwrap();
        assert!(overlay.contains("above the current one"), "{overlay}");
        assert_eq!(fix(DiskError::NotWholeSectors(ByteSize::ZERO)), None);
    }
}
