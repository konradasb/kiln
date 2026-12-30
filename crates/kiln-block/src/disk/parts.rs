//! The parts of a disk, for a process that did not inherit it.
//!
//! On Linux, the child of a fork inherits the disks that its parent has created for it. On macOS,
//! the child is no copy of its parent. It receives the open files of its disks over a socket, and a
//! description of the rest.

use std::fs::File;
use std::io::PipeReader;
use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use kiln_image::{Image, ImageAccess, ImageError, WhenInUse};
use kiln_image_formats::ImageFormat;
use kiln_overlay::Layers;
use serde::{Deserialize, Serialize};

use super::Disk;
use crate::disk_error::DiskError;
use crate::formatted_image::FormattedImage;
use crate::layer_files::{OpenLayer, check_passed_layer};
use crate::overlay_file::{Lifetime, OverlayFile, SharedOverlayFile};
use crate::settling::Settling;

/// A disk that another process can use. Its files stay locked.
#[derive(Debug)]
pub struct DiskParts {
    /// The description.
    pub description: DiskDescription,
    /// The layers, as a message of [`Layers::to_message`].
    pub layers: Vec<u8>,
    /// The open files, in this order: the base, the files that it refers to, the layers from the
    /// lowest to the highest, both descriptors of the overlay, and the state of the highest layer.
    pub files: Vec<OwnedFd>,
}

/// The parts of a disk that are neither files nor layers.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DiskDescription {
    /// The serial number that the guest reads.
    id: String,
    /// The number of files that the base refers to.
    referenced_count: usize,
    /// The number of layers.
    layer_count: usize,
    /// The number of layers in the spec.
    listed_layer_count: usize,
    /// The minimum number of sectors of the disk.
    min_sector_count: u64,
    /// The overlay, if there is one.
    overlay: Option<OverlayDescription>,
}

/// The parts of an overlay that are not files.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct OverlayDescription {
    /// Whether the overlay is deleted with the VM.
    is_temporary: bool,
    /// Whether the highest layer may not be durable yet, so that there is a file that reports its
    /// state.
    has_unsettled_layer: bool,
}

impl OverlayDescription {
    /// Returns the lifetime.
    fn lifetime(self) -> Lifetime {
        if self.is_temporary {
            Lifetime::Temporary
        } else {
            Lifetime::Kept
        }
    }
}

impl DiskDescription {
    /// Returns the number of files.
    #[must_use]
    pub fn file_count(&self) -> usize {
        let of_overlay = self.overlay.map_or(0, |overlay| {
            2_usize.saturating_add(overlay.has_unsettled_layer.into())
        });
        self.referenced_count
            .saturating_add(1)
            .saturating_add(self.layer_count)
            .saturating_add(of_overlay)
    }
}

impl Disk {
    /// Returns the parts of a disk that was created for another process.
    ///
    /// # Errors
    ///
    /// Fails if the guest writes to the base, or if this process has too many open files.
    pub fn to_parts(&self) -> Result<DiskParts, DiskError> {
        // Neither disk servers nor direct I/O exist on this system.
        let is_unsupported = self.server.is_some() || self.alignment().is_some();
        if self.image.access() != ImageAccess::ReadOnly || is_unsupported {
            return Err(DiskError::NotShareable);
        }
        let referenced = self.formatted.iter();
        let referenced = referenced.flat_map(|formatted| formatted.referenced_files());
        let referenced: Vec<_> = referenced.collect();
        let mut files = vec![self.image.file().as_fd()];
        files.extend(&referenced);
        files.extend(self.layers.iter().map(|layer| layer.file.as_fd()));
        let (layers, overlay) = match self.overlay() {
            None => (Vec::new(), None),
            Some(overlay) => {
                let below = overlay.below();
                files.extend([overlay.as_fd(), overlay.readable()]);
                files.extend(below.map(AsFd::as_fd));
                let description = OverlayDescription {
                    is_temporary: overlay.lifetime() == Lifetime::Temporary,
                    has_unsettled_layer: below.is_some(),
                };
                (overlay.layers()?.to_message(), Some(description))
            }
        };
        let files = files.into_iter().map(|file| file.try_clone_to_owned());
        Ok(DiskParts {
            description: DiskDescription {
                id: self.id.clone(),
                referenced_count: referenced.len(),
                layer_count: self.layers.len(),
                listed_layer_count: self.listed_layer_count,
                min_sector_count: self.min_sector_count,
                overlay,
            },
            layers,
            files: files.collect::<Result<_, _>>().map_err(ImageError::Open)?,
        })
    }

    /// Returns the disk with these parts. `format` is that of a base that is not raw, and
    /// `referenced` contains the paths of the files that it refers to, as for
    /// [`Self::from_formatted_image`].
    ///
    /// # Errors
    ///
    /// Fails if the parts do not match each other.
    pub fn from_parts(
        parts: DiskParts,
        format: Option<ImageFormat>,
        referenced: &[PathBuf],
    ) -> Result<Self, DiskError> {
        let DiskParts {
            description,
            layers,
            files,
        } = parts;
        if files.len() != description.file_count()
            || description.referenced_count != referenced.len()
        {
            return Err(DiskError::MissingParts);
        }
        let mut files = files.into_iter().map(File::from);
        let mut next = || files.next().ok_or(DiskError::MissingParts);
        let open = |file| Image::from_file(file, ImageAccess::ReadOnly, WhenInUse::Refuse);
        let image = open(next()?)?;
        let images = referenced.iter().map(|_| Ok(open(next()?)?));
        let images: Vec<Image> = images.collect::<Result<_, DiskError>>()?;
        let base = match format {
            None => Self::from_image(image, &description.id)?,
            Some(format) => {
                let formatted = FormattedImage::with_files(&image, format, referenced, images)?;
                Self::with_format(image, formatted, &description.id)?
            }
        };
        let open_layers = (0..description.layer_count).map(|_| {
            let file = next()?;
            check_passed_layer(&file)?;
            Ok(OpenLayer::new(Arc::new(file), None))
        });
        let open_layers: Vec<_> = open_layers.collect::<Result<_, DiskError>>()?;
        let overlay = description.overlay.map(|overlay| {
            let shared = SharedOverlayFile {
                writable: next()?,
                readable: next()?,
                lifetime: overlay.lifetime(),
                below: overlay
                    .has_unsettled_layer
                    .then(&mut next)
                    .transpose()?
                    .map(|file| Settling::from(PipeReader::from(OwnedFd::from(file)))),
            };
            let layers = Layers::from_message(&layers)?;
            if layers.count() != description.layer_count {
                return Err(DiskError::MissingParts);
            }
            OverlayFile::from_shared(shared, description.min_sector_count, layers).map(Arc::new)
        });
        Ok(Self {
            overlay: overlay.transpose()?,
            layers: open_layers,
            listed_layer_count: description.listed_layer_count,
            min_sector_count: description.min_sector_count,
            is_shared: AtomicBool::new(true),
            ..base
        })
    }
}
