//! The overlay of a child that another process has created for it.

use std::fs::File;

use kiln_overlay::{Layers, WhenNew};

use super::open_file::OpenFile;
use super::{Lifetime, OverlayFile};
use crate::DiskError;
use crate::settling::Settling;

/// The files of an overlay without data, whose header exists.
#[derive(Debug)]
pub(crate) struct SharedOverlayFile {
    /// The descriptor for the guest's writes.
    pub(crate) writable: File,
    /// The descriptor for the users of the layer after a freeze.
    pub(crate) readable: File,
    /// The lifetime of the file.
    pub(crate) lifetime: Lifetime,
    /// The state of the layer below, if it may not be durable yet.
    pub(crate) below: Option<Settling>,
}

impl OverlayFile {
    /// Returns the overlay in shared files, above `layers`.
    pub(crate) fn from_shared(
        shared: SharedOverlayFile,
        min_sector_count: u64,
        layers: Layers,
    ) -> Result<Self, DiskError> {
        let file = OpenFile::from_passed(shared.writable, shared.readable)?;
        let lifetime = shared.lifetime;
        let overlay = Self::with_disk(file, lifetime, min_sector_count, layers, WhenNew::Refuse)?;
        Ok(Self {
            below: shared.below,
            ..overlay
        })
    }
}
