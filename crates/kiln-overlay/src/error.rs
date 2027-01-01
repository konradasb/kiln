//! The errors of overlays.

use std::io;

use thiserror::Error;

use crate::layers::MAX_LAYERS;

/// Reasons why an overlay cannot be used.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum OverlayError {
    /// The overlay is empty, but must contain data.
    #[error("the overlay is empty, but the guest has written to it before")]
    Empty,
    /// The file has another format.
    #[error("the file is not an overlay")]
    NotAnOverlay,
    /// The format version is not supported.
    #[error(
        "the overlay has format version {version}, but this version of Kiln supports only 1 and 2"
    )]
    OtherVersion {
        /// The format version of the overlay.
        version: u32,
    },
    /// The overlay belongs to a base of another size.
    #[error("the overlay is for a disk image of {overlay} sectors, but this one has {disk}")]
    OtherDisk {
        /// The size of the base in the overlay, in sectors.
        overlay: u64,
        /// The actual size of the base, in sectors.
        disk: u64,
    },
    /// The content of the file is invalid.
    #[error("the overlay is damaged: {problem}")]
    Damaged {
        /// The problem.
        problem: &'static str,
    },
    /// The overlay is a layer, and must not be written to.
    #[error("the overlay was frozen by a fork of its VM, and other overlays may depend on it")]
    Frozen,
    /// The overlay is being frozen, and is not durable yet.
    #[error("the overlay is still being frozen after a fork of its VM")]
    Freezing,
    /// A live migration or a merge has not completed the overlay.
    #[error(
        "the overlay is incomplete, because the migration or merge that wrote it did not finish; \
         delete the file"
    )]
    Incomplete,
    /// The overlay is used as a layer, but is still writable.
    #[error("the overlay is not frozen, so it cannot be a layer")]
    NotFrozen,
    /// The overlay does not match the layers below it.
    #[error("the overlay was created on top of other layers, or the layers are in the wrong order")]
    OtherLayers,
    /// The layers have other contents than the disk in a snapshot.
    #[error(
        "the layer does not belong to the snapshot, which describes other contents of the disk"
    )]
    OtherContents,
    /// The content of a merged layer differs from that of the layers that it would replace.
    #[error("the file does not contain exactly the layers that it would replace")]
    OtherMergedLayers,
    /// The disk would have more than [`MAX_LAYERS`] layers.
    #[error("a disk can have no more than {MAX_LAYERS} layers")]
    TooManyLayers,
    /// A merge requires at least one layer.
    #[error("no layers to merge")]
    NoLayers,
    /// The disk would become smaller, and lose data.
    #[error("a disk with an overlay can only grow")]
    Shrinking,
    /// The map cannot represent the new size of the disk, or the file would be too large.
    #[error("the overlay has space for a disk of no more than {limit} sectors")]
    NoRoom {
        /// The maximum size of the disk, in sectors.
        limit: u64,
    },
    /// The overlay file would exceed the maximum file size.
    #[error("the disk is too large for an overlay")]
    DiskTooLarge,
    /// The host failed to read or write the file.
    #[error("cannot read or write the overlay: {0}")]
    Access(#[from] io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_access_names_its_cause() {
        let error = OverlayError::from(io::Error::from(io::ErrorKind::StorageFull));
        assert_eq!(
            error.to_string(),
            "cannot read or write the overlay: no storage space"
        );
    }
}
