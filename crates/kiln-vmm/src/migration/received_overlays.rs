//! The persistent overlays that the source copies to this host.
//!
//! The files are created before the source sends anything, so that an existing file or a missing
//! base is reported early. They are removed again unless the VM continues here.

use std::collections::BTreeSet;
use std::io;
use std::ops::Range;
use std::path::PathBuf;

use kiln_block::ReceivedOverlayFile;
use kiln_migration::MigrationError;
use kiln_spec::{DiskSpec, VmSpec};

use super::Outline;
use crate::machine::receive_overlay;
use crate::{PassedFiles, RestoreError};

/// The overlays that arrive. A drop removes their files, unless [`Self::keep`] was called.
#[derive(Debug, Default)]
pub(super) struct ReceivedOverlays(Vec<ReceivedOverlay>);

/// The overlay of one disk.
#[derive(Debug)]
struct ReceivedOverlay {
    /// The ID of the disk.
    disk: String,
    /// The file.
    file: ReceivedOverlayFile,
}

impl ReceivedOverlays {
    /// Creates the files of all overlays that the source wants to copy.
    pub(super) fn create(outline: &Outline, passed: &PassedFiles) -> Result<Self, RestoreError> {
        let mut disks = BTreeSet::new();
        let overlays = outline.copied_overlays.iter().map(|copied| {
            let disk = find(&outline.spec, &copied.disk);
            let contents = copied.contents();
            let (Some(disk), Some(contents), true) = (disk, contents, disks.insert(&copied.disk))
            else {
                return Err(MigrationError::Damaged("a copied overlay is invalid").into());
            };
            Ok(ReceivedOverlay {
                disk: copied.disk.clone(),
                file: receive_overlay(disk, &contents, passed)?,
            })
        });
        // After an error, the drop of the other overlays removes their files.
        overlays.collect::<Result<_, RestoreError>>().map(Self)
    }

    /// Stores the content of sectors.
    pub(super) fn write(
        &mut self,
        disk: u32,
        sectors: Range<u64>,
        data: &[u8],
    ) -> Result<(), RestoreError> {
        self.change(disk, |file| file.write(sectors, data))
    }

    /// Fills sectors with zeros.
    pub(super) fn clear(&mut self, disk: u32, sectors: Range<u64>) -> Result<(), RestoreError> {
        self.change(disk, |file| file.clear(sectors))
    }

    /// Makes everything durable that has arrived.
    pub(super) fn commit(&mut self) -> Result<(), RestoreError> {
        self.change_all(ReceivedOverlayFile::commit)
    }

    /// Completes all overlays, so that the VM can open them. On return, their content is durable.
    pub(super) fn complete(&mut self) -> Result<(), RestoreError> {
        self.change_all(ReceivedOverlayFile::complete)
    }

    /// Checks that the final spec of the VM uses the files that were created here. It can differ
    /// from the one in the outline only because of an error of the source.
    pub(super) fn check_spec(&self, spec: &VmSpec) -> Result<(), RestoreError> {
        let is_used = |overlay: &ReceivedOverlay| {
            let disk = find(spec, &overlay.disk);
            disk.and_then(|disk| disk.overlay.as_deref()) == Some(overlay.file.path())
        };
        if self.0.iter().all(is_used) {
            return Ok(());
        }
        Err(MigrationError::Damaged("the disks differ from those in the outline").into())
    }

    /// Keeps the files, because the VM continues here.
    pub(super) fn keep(self) {
        for overlay in self.0 {
            overlay.file.keep();
        }
    }

    /// Removes the files, because the VM continues at the source. Returns the paths of those that
    /// remain.
    pub(super) fn remove(self) -> Vec<PathBuf> {
        let remaining = self.0.into_iter().filter_map(|overlay| {
            let path = overlay.file.path().to_owned();
            let error = overlay.file.remove().err()?;
            log::warn!("cannot remove the overlay {}: {error}", path.display());
            Some(path)
        });
        remaining.collect()
    }

    /// Changes one of the files. The source has chosen `disk`.
    fn change(
        &mut self,
        disk: u32,
        change: impl FnOnce(&mut ReceivedOverlayFile) -> io::Result<()>,
    ) -> Result<(), RestoreError> {
        let position = usize::try_from(disk).ok();
        let overlay = position.and_then(|position| self.0.get_mut(position));
        let unknown = MigrationError::Damaged("the source did not announce this overlay");
        overlay.ok_or(unknown)?.change(change)
    }

    /// Changes all files.
    fn change_all(
        &mut self,
        change: impl Fn(&mut ReceivedOverlayFile) -> io::Result<()>,
    ) -> Result<(), RestoreError> {
        let mut overlays = self.0.iter_mut();
        overlays.try_for_each(|overlay| overlay.change(&change))
    }
}

impl ReceivedOverlay {
    /// Changes the file.
    fn change(
        &mut self,
        change: impl FnOnce(&mut ReceivedOverlayFile) -> io::Result<()>,
    ) -> Result<(), RestoreError> {
        change(&mut self.file).map_err(|source| RestoreError::DiskNotStored {
            disk: format!("the overlay of the disk `{}`", self.disk),
            source,
        })
    }
}

/// Returns the disk with this ID.
fn find<'spec>(spec: &'spec VmSpec, id: &str) -> Option<&'spec DiskSpec> {
    let mut disks = spec.disks.iter();
    disks.find(|disk| disk.id.as_deref() == Some(id))
}
