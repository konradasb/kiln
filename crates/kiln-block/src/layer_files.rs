//! The files of the frozen layers below an overlay.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kiln_image::{
    Alignment, AlignmentError, ImageAccess, ImageError, PageCache, lock, once_free, open_file,
};
use kiln_overlay::{HEADER_SIZE, Layers, OverlayError};
use kiln_served_image::{ServedImage, ServerSettings};
use rustix::fs::{OFlags, fcntl_getfl};

use crate::disk_error::DiskError;
use crate::overlay_file::check_kind;

/// The file of a frozen layer.
#[derive(Clone, Debug)]
pub enum LayerFile {
    /// The disk opens the file at this path.
    At(PathBuf),
    /// The file is already open, because this process may be unable to open it.
    Open {
        /// The path, for error messages.
        path: PathBuf,
        /// The file, open for reading only. Its lock is shared with all holders of the same open
        /// file.
        file: Arc<File>,
    },
    /// A disk server writes the file on demand.
    Served(ServerSettings),
}

/// A frozen layer that is open.
#[derive(Clone, Debug)]
pub(crate) struct OpenLayer {
    /// The file. It is locked while it is open.
    pub(crate) file: Arc<File>,
    /// The disk server that writes the file, if it does so on demand. The header and the map are
    /// complete.
    pub(crate) server: Option<Arc<ServedImage>>,
    /// The alignment of requests, if the file bypasses the page cache of the host.
    pub(crate) alignment: Option<Alignment>,
}

impl LayerFile {
    /// Returns the path, for error messages. An image of a disk server is shown as a file below the
    /// socket.
    fn path(&self) -> PathBuf {
        match self {
            Self::At(path) | Self::Open { path, .. } => path.clone(),
            Self::Served(settings) => settings.socket.join(&settings.image),
        }
    }

    /// Returns an error that names this layer. The number of layers is a problem of the disk, and
    /// not of this layer.
    pub(crate) fn error(&self, source: DiskError) -> DiskError {
        match source {
            DiskError::Overlay(OverlayError::TooManyLayers) => source,
            _ => DiskError::Layer {
                path: self.path(),
                source: Box::new(source),
            },
        }
    }

    /// Opens, checks and locks the layer.
    fn open(&self, page_cache: PageCache) -> Result<OpenLayer, DiskError> {
        match self {
            Self::Served(settings) => connect(settings),
            Self::At(_) | Self::Open { .. } => self.open_complete(page_cache),
        }
    }

    /// Opens, checks and locks a file that contains the whole layer.
    fn open_complete(&self, page_cache: PageCache) -> Result<OpenLayer, DiskError> {
        let file = match self {
            Self::Served(_) => return Err(DiskError::IncompleteLayer),
            Self::At(path) => open_layer(path, page_cache),
            Self::Open { file, .. } => {
                check_access(file)?;
                if (page_cache, PageCache::of(file)) == (PageCache::Bypassed, PageCache::Used) {
                    return Err(ImageError::from(AlignmentError::NotDirect).into());
                }
                if once_settled(file)? {
                    Ok(Arc::clone(file))
                } else if Layers::is_freezing(file)? {
                    // This process cannot complete the freeze, because the file is read-only.
                    Err(OverlayError::Freezing.into())
                } else {
                    Err(ImageError::InUse.into())
                }
            }
        }?;
        let alignment = match PageCache::of(&file) {
            PageCache::Used => None,
            PageCache::Bypassed => Some(Alignment::of(&file).map_err(ImageError::from)?),
        };
        Ok(OpenLayer::new(file, alignment))
    }
}

impl From<PathBuf> for LayerFile {
    fn from(path: PathBuf) -> Self {
        Self::At(path)
    }
}

impl OpenLayer {
    /// Returns the layer in a complete file.
    pub(crate) fn new(file: Arc<File>, alignment: Option<Alignment>) -> Self {
        Self {
            file,
            server: None,
            alignment,
        }
    }
}

/// Opens frozen layers. The header and the map of each are complete.
pub(crate) fn open_layers(
    layers: &[LayerFile],
    page_cache: PageCache,
) -> Result<Vec<OpenLayer>, DiskError> {
    open_each(layers, |layer| layer.open(page_cache))
}

/// Opens frozen layers whose content this process copies. A layer from a disk server is refused,
/// because a copy cannot wait for missing pieces.
pub(crate) fn open_complete_layers(
    layers: &[LayerFile],
    page_cache: PageCache,
) -> Result<Vec<OpenLayer>, DiskError> {
    open_each(layers, |layer| layer.open_complete(page_cache))
}

/// Opens layers with a function, whose errors then name the layer.
fn open_each(
    layers: &[LayerFile],
    open: impl Fn(&LayerFile) -> Result<OpenLayer, DiskError>,
) -> Result<Vec<OpenLayer>, DiskError> {
    let opened = layers
        .iter()
        .map(|layer| open(layer).map_err(|source| layer.error(source)));
    opened.collect()
}

/// Reads the headers and the maps of open layers, and adds them on top of `below`. `layers` are the
/// same layers, whose paths are for errors.
pub(crate) fn read_layers<'layer>(
    below: Layers,
    layers: impl IntoIterator<Item = &'layer LayerFile>,
    files: &[OpenLayer],
) -> Result<Layers, DiskError> {
    let mut layers = layers.into_iter().zip(files);
    layers.try_fold(below, |below, (layer, open)| {
        below
            .with_next(&open.file)
            .map_err(|source| layer.error(source.into()))
    })
}

/// Connects to the disk server of a layer, and waits for the header and the map. The disk needs
/// both before it can locate any data.
fn connect(settings: &ServerSettings) -> Result<OpenLayer, DiskError> {
    let (server, image) = ServedImage::connect(settings.clone())?;
    // The duplicate shares the lock of the image.
    let file = image.file().try_clone().map_err(ImageError::Open)?;
    server.fetch_before_start(&(0..HEADER_SIZE))?;
    server.fetch_before_start(&(0..Layers::metadata_size(&file)?))?;
    Ok(OpenLayer {
        file: Arc::new(file),
        server: Some(Arc::new(server)),
        // The server and its other clients write the file through the page cache.
        alignment: None,
    })
}

/// Checks and locks a layer that another process has opened. This function does not wait for the
/// lock, because a confined thread may not sleep.
pub(crate) fn check_passed_layer(file: &File) -> Result<(), DiskError> {
    check_access(file)?;
    Ok(lock(file, ImageAccess::ReadOnly)?)
}

/// Checks that a file is a regular one, and open for reading only.
fn check_access(file: &File) -> Result<(), DiskError> {
    let flags = fcntl_getfl(file).map_err(|error| ImageError::Open(error.into()))?;
    let metadata = file.metadata().map_err(ImageError::Open)?;
    // A guest that has compromised this process must not change the disks of other VMs.
    if flags & OFlags::ACCMODE != OFlags::RDONLY || !metadata.is_file() {
        return Err(DiskError::NotAPassedLayer);
    }
    Ok(())
}

/// Opens a frozen layer.
fn open_layer(path: &Path, page_cache: PageCache) -> Result<Arc<File>, DiskError> {
    check_kind(path)?;
    let file = open_file(OpenOptions::new().read(true), path, page_cache)?;
    if !once_settled(&file)? {
        file.unlock().map_err(ImageError::Lock)?;
        end_interrupted_freeze(path)?;
        lock(&file, ImageAccess::ReadOnly)?;
    }
    Ok(Arc::new(file))
}

/// Locks a layer, and waits for a short time until it is durable. If its VM was forked recently,
/// the freeze may not be complete yet. Returns false if a writer still uses the layer, or if the
/// freeze is still incomplete.
fn once_settled(file: &File) -> Result<bool, DiskError> {
    let is_usable = once_free(|| {
        lock(file, ImageAccess::ReadOnly)?;
        match Layers::is_freezing(file) {
            Ok(true) => Err(ImageError::InUse),
            // Another attempt would not avoid an error of the file.
            finished => Ok(finished),
        }
    });
    match is_usable {
        Err(ImageError::InUse) => Ok(false),
        result => {
            result??;
            Ok(true)
        }
    }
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
    complete_freeze(&file)
}

/// Completes the freeze of a layer that this process has locked as its only user, and unlocks it.
/// The caller locks the layer again without a wait, so the lock must not depend on the end of all
/// copies of the file.
fn complete_freeze(file: &File) -> Result<(), DiskError> {
    Layers::end_interrupted_freeze(file)?;
    Ok(file.unlock().map_err(ImageError::Lock)?)
}

#[cfg(test)]
mod tests {
    use kiln_overlay::{Overlay, WhenNew};
    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn a_child_process_does_not_keep_a_completed_layer_locked() {
        let directory = TestDirectory::new("layer");
        let path = directory.join("overlay");
        let mut options = File::options();
        let options = options.read(true).write(true).create(true).truncate(false);
        let file = options.open(&path).unwrap();
        Overlay::open(&file, 8, Layers::none(8), WhenNew::Create).unwrap();
        lock(&file, ImageAccess::ReadWrite).unwrap();
        // A new process has a copy of each open file until its program runs.
        let copy = file.try_clone().unwrap();
        complete_freeze(&file).unwrap();
        drop(file);
        lock(&File::open(&path).unwrap(), ImageAccess::ReadOnly).unwrap();
        drop(copy);
    }
}
