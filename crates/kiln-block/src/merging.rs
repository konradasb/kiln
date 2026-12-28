//! Merges several layers into one, so that a disk needs fewer files and fewer lookups.
//!
//! Layers never change, so a merge is possible while VMs use them. A running VM keeps the original
//! layers until it receives the merged one: see `Block::use_merged_layer`.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kiln_overlay::{Layers, Overlay, OverlayError, Place, SECTOR_SIZE};

use crate::DiskError;
use crate::copying::copy_range;
use crate::layer_files::{LayerFile, open_layers};
use crate::overlay_file::MODE;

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
    let file = options.open(merged).map_err(|source| DiskError::Create {
        path: merged.to_owned(),
        source,
    })?;
    write_merged_layers(layers, &file, is_wanted).inspect_err(|_| {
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
    let files = open_layers(&files)?;
    let layers = Layers::open_part(&files)?;
    Ok(copy(&layers, &files, merged, is_wanted)?)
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
