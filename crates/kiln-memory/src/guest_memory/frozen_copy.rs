//! A copy-on-write copy of the memory within the process.
//!
//! A snapshot can write the copy to a file while the guest already continues. On Linux, the caller
//! forks the process or protects the pages of the guest for this purpose.

use std::sync::{Arc, OnceLock};

use super::attached_files::AttachedFiles;
use super::content::Content;
use super::file_sizes::FileSizes;
use super::{GuestMemory, Region, Shared};
use crate::MemoryError;
use crate::host::HAS_FROZEN_COPIES;
use crate::plugged_blocks::PluggedBlocks;

impl GuestMemory {
    /// Whether the host supports [`Self::frozen_copy`].
    pub const HAS_FROZEN_COPIES: bool = HAS_FROZEN_COPIES;

    /// Returns memory with the current content, in which later writes to this memory do not appear.
    /// The guest must not run during the call. Each page is copied when either memory first
    /// changes it. The copy has no attached files.
    ///
    /// Returns `None` if the host does not support such a copy, or if the memory is in a file.
    ///
    /// # Errors
    ///
    /// Fails if some of the content is lost, or if the host has too little memory.
    pub fn frozen_copy(&self) -> Result<Option<Self>, MemoryError> {
        if self.shared.file.is_some() {
            return Ok(None);
        }
        let mut regions = Vec::with_capacity(self.shared.regions.len());
        for region in &self.shared.regions {
            let copy = region.mapping.frozen_copy();
            let copy = copy.map_err(|source| MemoryError::Host {
                action: "copy",
                size: region.range.size,
                source,
            })?;
            let Some(mapping) = copy else {
                return Ok(None);
            };
            regions.push(Region {
                range: region.range,
                mapping,
                written: OnceLock::new(),
                plugged: region.plugged.as_ref().map(PluggedBlocks::frozen_copy),
            });
        }
        let copy = Self {
            shared: Arc::new(Shared {
                regions,
                files: AttachedFiles::default(),
                file: None,
                present: OnceLock::new(),
                content: Content::default(),
                sizes: FileSizes::default(),
                stays_here: true,
                write_log: OnceLock::new(),
            }),
        };
        if self.is_withheld() {
            copy.declare_withheld();
        }
        // A page that was lost before the copy contains zeros in it.
        self.check_content()?;
        Ok(Some(copy))
    }
}

#[cfg(target_os = "macos")]
#[cfg(test)]
mod tests;
