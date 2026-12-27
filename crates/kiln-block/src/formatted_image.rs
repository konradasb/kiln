//! An image that is not raw, such as a qcow2 image, as the base of a disk.
//!
//! The map of the image is read once, at the start. A read of the guest is then redirected to the
//! position of its data, and the kernel transfers the data directly to guest memory, like that of a
//! raw image. Only compressed clusters need the worker.

use std::fs::File;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};

use kiln_image::{Image, ImageAccess};
use kiln_image_formats::{ImageFormat, ImageMap, ReferencedFile};

use crate::DiskError;

/// The layout of an image that is not raw.
#[derive(Debug)]
pub(crate) struct FormattedImage {
    /// The location of each sector.
    map: ImageMap,
    /// The files that the image refers to, in the order of the map. They are locked while they are
    /// open.
    referenced: Vec<Image>,
}

impl FormattedImage {
    /// Reads the layout of an image. `referenced` contains the files that it may refer to.
    ///
    /// # Errors
    ///
    /// Fails if one of these files cannot be opened, or if the image cannot be used.
    pub(crate) fn read(
        image: &Image,
        format: ImageFormat,
        referenced: &[PathBuf],
    ) -> Result<Self, DiskError> {
        let files = referenced.iter().map(|path| open_referenced(path));
        let files: Vec<Image> = files.collect::<Result<_, _>>()?;
        let named = referenced.iter().zip(&files);
        let named = named.map(|(path, image)| ReferencedFile {
            path,
            file: image.file(),
        });
        let named: Vec<ReferencedFile<'_>> = named.collect();
        Ok(Self {
            map: ImageMap::read(format, image.file(), &named)?,
            referenced: files,
        })
    }

    /// Returns the location of each sector.
    pub(crate) fn map(&self) -> &ImageMap {
        &self.map
    }

    /// Returns the files that the image refers to.
    pub(crate) fn referenced_files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        self.referenced.iter().map(|image| image.file().as_fd())
    }

    /// Returns all files in the order of the map. `image` is the file of the image itself.
    pub(crate) fn files<'files>(&'files self, image: &'files Image) -> Vec<&'files File> {
        let images = [image].into_iter().chain(&self.referenced);
        images.map(Image::file).collect()
    }
}

/// Opens a file that an image may refer to.
fn open_referenced(path: &Path) -> Result<Image, DiskError> {
    Image::open(path, ImageAccess::ReadOnly).map_err(|source| DiskError::ReferencedFile {
        path: path.to_owned(),
        source: Box::new(source),
    })
}
