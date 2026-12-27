//! An OCI layout: a directory with an index, and with the parts of images in files named by their
//! digests.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use crate::blob_source::{BlobSource, read_limited};
use crate::digest::Digest;
use crate::error::ImageError;
use crate::image::{Image, Selection};

/// The name of the index.
pub(crate) const INDEX_NAME: &str = "index.json";

/// The directory with the parts.
pub(crate) const BLOB_DIRECTORY: &str = "blobs/sha256";

/// A directory with an OCI layout.
#[derive(Clone, Debug)]
pub struct LayoutDirectory {
    /// The path.
    path: PathBuf,
}

impl LayoutDirectory {
    /// Returns the layout at a path. Nothing is read yet.
    #[must_use]
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
        }
    }

    /// Finds an image.
    ///
    /// # Errors
    ///
    /// Fails if the directory does not contain a layout with such an image.
    pub fn image(&self, selection: &Selection) -> Result<Image, ImageError> {
        let index = open_file(&self.path.join(INDEX_NAME));
        let index = index.map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => ImageError::NoImage,
            _ => ImageError::Read {
                part: format!("`{INDEX_NAME}`"),
                source,
            },
        })?;
        Image::from_index(&read_limited(index, "index")?, self, selection)
    }
}

impl BlobSource for LayoutDirectory {
    type Reader = File;

    fn open(&self, digest: &Digest) -> io::Result<File> {
        // The digits of a digest cannot lead out of the directory.
        open_file(&self.path.join(BLOB_DIRECTORY).join(digest.digits()))
    }
}

/// Opens a file. A named pipe, for example, would block the program.
fn open_file(path: &Path) -> io::Result<File> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::other("this is not a file"));
    }
    File::open(path)
}
