//! The creation of a disk from its base, before it has an overlay.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

use kiln_image::{Image, ImageAccess, ImageError, WhenInUse};
use kiln_image_formats::ImageFormat;
use kiln_served_image::{ServedImage, ServerFiles, ServerSettings};
use kiln_units::ByteSize;

use super::{Disk, SECTOR_SIZE, whole_sectors};
use crate::disk_error::DiskError;
use crate::formatted_image::FormattedImage;

impl Disk {
    /// Opens a disk. Its serial number consists of the first 20 bytes of `id`.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be opened or is not a disk, or if another VM uses it and at least
    /// one of the two writes to it.
    pub fn open(path: &Path, access: ImageAccess, id: &str) -> Result<Self, ImageError> {
        Self::from_image(Image::open(path, access)?, id)
    }

    /// Returns the disk in a passed file, for a process that cannot open it. The file has the
    /// restrictions of [`Image::from_file`].
    ///
    /// # Errors
    ///
    /// Fails if the file is not a disk, if its access mode does not allow `access`, or if another
    /// VM uses it and at least one of the two writes to it.
    pub fn from_file(
        file: File,
        access: ImageAccess,
        id: &str,
        when_in_use: WhenInUse,
    ) -> Result<Self, ImageError> {
        Self::from_image(Image::from_file(file, access, when_in_use)?, id)
    }

    /// Returns the disk in an image that is not raw. The guest can write to the disk only with an
    /// overlay. `referenced` contains the files that the image may refer to, for example its
    /// backing files.
    ///
    /// # Errors
    ///
    /// Fails if a referenced file cannot be opened, if another VM writes to it, or if the image
    /// cannot be used: see [`FormatError`](kiln_image_formats::FormatError).
    pub fn from_formatted_image(
        image: Image,
        format: ImageFormat,
        referenced: &[PathBuf],
        id: &str,
    ) -> Result<Self, DiskError> {
        let formatted = FormattedImage::read(&image, format, referenced)?;
        Ok(Self::with_format(image, formatted, id)?)
    }

    /// Returns the disk in an image with this layout.
    pub(super) fn with_format(
        image: Image,
        formatted: FormattedImage,
        id: &str,
    ) -> Result<Self, ImageError> {
        let sector_count = formatted.map().sector_count();
        Ok(Self {
            formatted: Some(Arc::new(formatted)),
            ..Self::with_sectors(image, sector_count, id)?
        })
    }

    /// Returns the disk whose image a disk server fetches on demand. The guest can write to the
    /// disk only with an overlay. [`Self::start_fetching`] must be called before the first read.
    ///
    /// # Errors
    ///
    /// Fails if the server does not provide the image, or if its file cannot be used.
    pub fn from_server(settings: ServerSettings, id: &str) -> Result<Self, DiskError> {
        Self::from_served_image(ServedImage::connect(settings)?, id)
    }

    /// Returns the disk like [`Self::from_server`], for a process that can neither connect to the
    /// server nor wait for it.
    ///
    /// # Errors
    ///
    /// Fails if the server has not answered on the passed connection, if it does not provide the
    /// image, or if its file cannot be used.
    pub fn from_server_files(
        settings: ServerSettings,
        files: ServerFiles,
        id: &str,
    ) -> Result<Self, DiskError> {
        Self::from_served_image(ServedImage::from_files(settings, files)?, id)
    }

    /// Returns the disk with the image of a server.
    fn from_served_image(
        (server, image): (ServedImage, Image),
        id: &str,
    ) -> Result<Self, DiskError> {
        Ok(Self {
            server: Some(Arc::new(server)),
            ..Self::from_image(image, id)?
        })
    }

    /// Returns the disk in a raw image.
    ///
    /// # Errors
    ///
    /// Fails if the image does not contain a sector.
    pub fn from_image(image: Image, id: &str) -> Result<Self, ImageError> {
        let base_sector_count = image.size()?.as_u64() / SECTOR_SIZE;
        Self::with_sectors(image, base_sector_count, id)
    }

    /// Returns the disk with this number of sectors in an image.
    fn with_sectors(image: Image, base_sector_count: u64, id: &str) -> Result<Self, ImageError> {
        if base_sector_count == 0 {
            return Err(ImageError::Empty);
        }
        Ok(Self {
            image,
            formatted: None,
            server: None,
            overlay: None,
            layers: Vec::new(),
            listed_layer_count: 0,
            base_sector_count: AtomicU64::new(base_sector_count),
            min_sector_count: base_sector_count,
            id: id.to_owned(),
            is_shared: AtomicBool::new(false),
            has_passed_overlay_on: AtomicBool::new(false),
        })
    }

    /// Sets the minimum size of the disk with an overlay, which is added afterwards. The sectors
    /// beyond the end of the base initially contain zeros. The disk is larger if its overlay or its
    /// layers are.
    ///
    /// # Errors
    ///
    /// Fails if the size is not a multiple of the sector size, or if the base is larger.
    pub fn with_min_size(self, size: ByteSize) -> Result<Self, DiskError> {
        let min_sector_count = whole_sectors(size)?;
        if min_sector_count < self.min_sector_count {
            return Err(DiskError::LargerImage {
                place: self.image.place(),
                actual: self.size(),
                wanted: size,
            });
        }
        Ok(Self {
            min_sector_count,
            ..self
        })
    }
}
