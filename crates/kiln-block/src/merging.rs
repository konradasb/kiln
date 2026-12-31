//! Merges several layers into one, so that a disk needs fewer files and fewer lookups.
//!
//! Layers never change, so a merge is possible while VMs use them. A running VM keeps the original
//! layers until it receives the merged one: see `Block::use_merged_layer`.
//!
//! A former temporary overlay has no path, and its map is only in the memory of the VM processes.
//! Another process can therefore merge such layers only after the VM has written their content to a
//! file: see [`UnlistedLayers`].

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kiln_image::PageCache;
use kiln_overlay::{Layers, Overlay, OverlayError, Place, SECTOR_SIZE};

use crate::copying::copy_range;
use crate::directory_sync::sync_directory_if_possible;
use crate::layer_files::{LayerFile, open_complete_layers};
use crate::overlay_file::MODE;
use crate::{Block, DiskError};

/// The maximum number of sectors between two checks for an interruption, which is 64 MiB.
const SECTORS_AT_ONCE: u64 = (64 << 20) / SECTOR_SIZE;

/// Merges consecutive layers of a disk, the lowest first, into a new file that can replace them. If
/// several layers contain a sector, the highest one takes precedence.
///
/// # Errors
///
/// Fails if a layer cannot be read, if the layers do not match, if the file exists or cannot be
/// written, or once `is_wanted` returns false. No new file remains after a failure.
pub fn merge_layers(
    layers: &[PathBuf],
    merged: &Path,
    is_wanted: impl Fn() -> bool,
) -> Result<(), DiskError> {
    let mut options = OpenOptions::new();
    let options = options.write(true).create_new(true).mode(MODE);
    let not_created = |source| DiskError::Create {
        path: merged.to_owned(),
        source,
    };
    let file = options.open(merged).map_err(not_created)?;
    // The spec of a VM can name the file after this function has returned, and its user can then
    // remove the original layers. The merge can take minutes, so an error of the directory precedes
    // it.
    let synced = sync_directory_if_possible(merged).map_err(not_created);
    let written = synced.and_then(|()| write_merged_layers(layers, &file, is_wanted));
    written.inspect_err(|_| {
        let _ = fs::remove_file(merged);
    })
}

/// Merges the layers into an empty file. The content is durable when this function returns.
///
/// # Errors
///
/// Fails like [`merge_layers`]. The content of the file is then undefined.
pub fn write_merged_layers(
    layers: &[PathBuf],
    merged: &File,
    is_wanted: impl Fn() -> bool,
) -> Result<(), DiskError> {
    let files: Vec<_> = layers.iter().cloned().map(LayerFile::from).collect();
    // The merge reads each layer once, so the page cache does no harm.
    let files = open_complete_layers(&files, PageCache::Used)?;
    let files: Vec<_> = files.into_iter().map(|layer| layer.file).collect();
    let layers = Layers::open_part(&files)?;
    Ok(copy(&layers, &files, merged, is_wanted)?)
}

/// The layers of a disk that its spec does not contain. They are former temporary overlays, or come
/// from the snapshot from which the VM was restored. All of them are above the layers in the spec.
#[derive(Clone, Debug)]
pub struct UnlistedLayers {
    /// The number of layers in the spec.
    listed_count: usize,
    /// The other layers.
    layers: Layers,
    /// Their files.
    files: Vec<Arc<File>>,
}

impl UnlistedLayers {
    /// Returns the number of layers in the spec, which are below these layers.
    #[must_use]
    pub fn listed_count(&self) -> usize {
        self.listed_count
    }

    /// Returns the number of these layers.
    #[must_use]
    pub fn count(&self) -> usize {
        self.files.len()
    }

    /// Merges these layers into an empty file, which then contains one layer. The content is
    /// durable when this method returns. Without layers, the file stays empty.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read or written, or once `is_wanted` returns false. The content of
    /// the file is then undefined.
    pub fn merge_into(&self, merged: &File, is_wanted: impl Fn() -> bool) -> Result<(), DiskError> {
        if self.files.is_empty() {
            return Ok(());
        }
        Ok(copy(&self.layers, &self.files, merged, is_wanted)?)
    }
}

impl Block {
    /// Returns the layers of the disk that its spec does not contain. The device must be at rest,
    /// but only until this method returns, because layers never change.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay, or if a driver uses the disk.
    pub fn unlisted_layers(&self) -> Result<UnlistedLayers, DiskError> {
        let storage = self.storage();
        let (listed_count, files) = storage.disk.unlisted_layer_files();
        let overlay = storage.disk.overlay().ok_or(DiskError::NotShareable)?;
        Ok(UnlistedLayers {
            listed_count,
            layers: overlay.layers_above_lowest(listed_count)?,
            files: files.iter().map(|layer| Arc::clone(&layer.file)).collect(),
        })
    }
}

/// Copies all sectors of the layers in `files` to an empty file, while `is_wanted` returns true.
fn copy(
    layers: &Layers,
    files: &[Arc<File>],
    target: &File,
    is_wanted: impl Fn() -> bool,
) -> Result<(), OverlayError> {
    let mut merged = Overlay::for_merged(target, layers)?;
    let sector_count = layers.sector_count();
    let mut next = 0;
    while next < sector_count {
        if !is_wanted() {
            return Err(io::Error::from(io::ErrorKind::Interrupted).into());
        }
        let run = layers.run(next..sector_count.min(next.saturating_add(SECTORS_AT_ONCE)));
        if let Place::Layer(number) = run.place
            && let Some(file) = files.get(number)
            && let Some(source) = layers.data_position(run.place, next)
            && let Some(position) = merged.data_position(Place::Overlay, next)
        {
            let size = run.end.saturating_sub(next).saturating_mul(SECTOR_SIZE);
            copy_range(file, target, source..source.saturating_add(size), position)?;
            merged.insert(next..run.end);
        }
        next = run.end;
    }
    // The frozen state also prevents later writes.
    merged.finish_freeze(target)?;
    Ok(())
}
