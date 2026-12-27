//! The files of the frozen layers below an overlay.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kiln_image::{ImageAccess, ImageError, lock, once_free};
use kiln_overlay::Layers;
use rustix::fs::{OFlags, fcntl_getfl};

use crate::disk_error::DiskError;
use crate::overlay_file::check_kind;

/// Opens frozen layers.
pub(crate) fn open_layers(paths: &[PathBuf]) -> Result<Vec<Arc<File>>, DiskError> {
    let files = paths.iter().map(|path| {
        open_layer(path).map_err(|source| DiskError::Layer {
            path: path.clone(),
            source: Box::new(source),
        })
    });
    files.collect()
}

/// Checks and locks a merged layer that another process has opened. This function does not wait for
/// the lock, because a confined thread may not sleep.
pub(crate) fn check_passed_layer(file: &File) -> Result<(), DiskError> {
    let flags = fcntl_getfl(file).map_err(|error| ImageError::Open(error.into()))?;
    let metadata = file.metadata().map_err(ImageError::Open)?;
    // A guest that has compromised this process must not change the disks of other VMs.
    if flags & OFlags::ACCMODE != OFlags::RDONLY || !metadata.is_file() {
        return Err(DiskError::NotAPassedLayer);
    }
    Ok(lock(file, ImageAccess::ReadOnly)?)
}

/// Opens a frozen layer.
fn open_layer(path: &Path) -> Result<Arc<File>, DiskError> {
    check_kind(path)?;
    let file = File::open(path).map_err(ImageError::Open)?;
    // If its VM was forked recently, the layer may not be durable yet.
    let is_usable = once_free(|| {
        lock(&file, ImageAccess::ReadOnly)?;
        match Layers::is_freezing(&file) {
            Ok(true) => Err(ImageError::InUse),
            // Another attempt would not avoid an error of the file.
            finished => Ok(finished),
        }
    });
    match is_usable {
        Err(ImageError::InUse) => {
            file.unlock().map_err(ImageError::Lock)?;
            end_interrupted_freeze(path)?;
            lock(&file, ImageAccess::ReadOnly)?;
        }
        result => {
            result??;
        }
    }
    Ok(Arc::new(file))
}

/// Completes an interrupted freeze of an unused layer. The cause is a crash of the host, or the end
/// of all processes that used the layer.
fn end_interrupted_freeze(path: &Path) -> Result<(), DiskError> {
    let options = OpenOptions::new().read(true).write(true).open(path);
    let file = options.map_err(ImageError::Open)?;
    lock(&file, ImageAccess::ReadWrite)?;
    log::warn!(
        "completing the interrupted freeze of the layer {}",
        path.display()
    );
    Ok(Layers::end_interrupted_freeze(&file)?)
}
