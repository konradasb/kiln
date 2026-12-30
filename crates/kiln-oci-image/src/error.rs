//! Errors of images.

use std::io;

use thiserror::Error;

use crate::architecture::Architecture;
use crate::digest::Digest;
use crate::ext4::VolumeError;
use crate::layer::{FileError, LayerError};
use crate::limits::{
    MAX_ARCHIVE_FILES, MAX_ARCHIVE_IMAGES, MAX_ARCHIVE_PATHS, MAX_DOCUMENT_SIZE, MAX_LAYERS,
};
use crate::tar::TarError;

/// The reason why an image cannot be used.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ImageError {
    /// The host cannot read a part of the image.
    #[error("cannot read {part}: {source}")]
    Read {
        /// The part of the image.
        part: String,
        /// The cause.
        source: io::Error,
    },
    /// The file is not a tar archive.
    #[error("the file is not a tar archive with an image: {0}")]
    Archive(TarError),
    /// The archive is compressed as a whole.
    #[error("the archive is compressed; decompress it first, for example with `gunzip`")]
    CompressedArchive,
    /// The archive contains too many files.
    #[error("the archive contains more than {MAX_ARCHIVE_FILES} files")]
    ArchiveFiles,
    /// The paths in the archive are too long in total.
    #[error("the paths of the files in the archive need more than {MAX_ARCHIVE_PATHS}")]
    ArchivePaths,
    /// The archive contains too many images.
    #[error("the archive contains more than {MAX_ARCHIVE_IMAGES} images")]
    ArchiveImages,
    /// The directory or the archive does not contain an image.
    #[error(
        "found neither `index.json` nor `manifest.json`, so this is not an OCI layout or an archive of `docker save`"
    )]
    NoImage,
    /// The directory or the archive contains several images, and the user has not selected one.
    #[error("found several images: {}", .0.join(", "))]
    SeveralImages(Vec<String>),
    /// The image that the user has selected does not exist.
    #[error("found no image with the name `{name}`{}", Names(available))]
    NoSuchImage {
        /// The name.
        name: String,
        /// The names that exist.
        available: Vec<String>,
    },
    /// The image does not support the architecture.
    #[error("the image does not support linux/{architecture}{}", Names(available))]
    Platform {
        /// The architecture.
        architecture: Architecture,
        /// The platforms that the image supports.
        available: Vec<String>,
    },
    /// The content is not a container image.
    #[error("the media type `{}` is not supported, so this is not a container image", .0.escape_debug())]
    MediaType(String),
    /// A document is not valid.
    #[error("the {document} of the image is invalid: {source}")]
    Document {
        /// The document.
        document: &'static str,
        /// The cause.
        source: serde_json::Error,
    },
    /// A document is too large.
    #[error("the {0} of the image has more than {MAX_DOCUMENT_SIZE} bytes")]
    DocumentSize(&'static str),
    /// Indexes refer to each other too deeply.
    #[error("the index of the image contains too many levels")]
    IndexDepth,
    /// A part of the image is missing.
    #[error("the image is incomplete: it lacks {0}")]
    Missing(String),
    /// A part of the image does not have the content that its digest identifies.
    #[error("the content of {part} is damaged: its digest is {actual}, and not {expected}")]
    WrongDigest {
        /// The part of the image.
        part: String,
        /// The digest in the image.
        expected: Digest,
        /// The digest of the content.
        actual: Digest,
    },
    /// The image has too many layers.
    #[error("the image has {0} layers, and the maximum is {MAX_LAYERS}")]
    TooManyLayers(usize),
    /// The manifest and the configuration do not belong together.
    #[error("the manifest has {layers} layers, and the configuration has {digests}")]
    LayerCount {
        /// The number of layers in the manifest.
        layers: usize,
        /// The number of layers in the configuration.
        digests: usize,
    },
    /// A layer cannot be unpacked.
    #[error("layer {number} ({digest}): {source}")]
    Layer {
        /// The number of the layer, from 1.
        number: usize,
        /// The digest of the layer.
        digest: Digest,
        /// The cause.
        source: LayerError,
    },
    /// The decompressed archive cannot be written.
    #[error("cannot write the decompressed archive: {0}")]
    TemporaryFile(io::Error),
    /// The disk cannot be written.
    #[error(transparent)]
    Disk(#[from] VolumeError),
}

impl ImageError {
    /// Returns whether the storage of the host has failed or is full. The image can be correct
    /// then.
    #[must_use]
    pub fn is_storage_failure(&self) -> bool {
        matches!(
            self,
            Self::TemporaryFile(_)
                | Self::Disk(VolumeError::Disk(_))
                | Self::Layer {
                    source: LayerError::File {
                        source: FileError::Volume(VolumeError::Disk(_)),
                        ..
                    },
                    ..
                }
        )
    }
}

/// The end of a message, with the available names if there are any. The names already have escape
/// sequences for special characters.
struct Names<'names>(&'names [String]);

impl std::fmt::Display for Names<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() {
            return Ok(());
        }
        write!(formatter, "; available: {}", self.0.join(", "))
    }
}
