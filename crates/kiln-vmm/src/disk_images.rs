//! Operations on disk images that are not raw, which require no VM.

use std::path::{Path, PathBuf};

use kiln_block::{DiskError, FormatError, ImageFormat, ImageOutline};
use kiln_error_codes::ErrorCode;
use kiln_image::{Image, ImageAccess};
use thiserror::Error;

use crate::machine::code_of_disk_error;

/// The reason why an image cannot be converted or inspected.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ImageFileError {
    /// The image cannot be used, or the raw image cannot be written.
    #[error("cannot use the image {}: {source}", path.display())]
    Unusable {
        /// The path of the image.
        path: PathBuf,
        /// The cause.
        source: DiskError,
    },
    /// The format of an image is unknown.
    #[error("the image {} has none of the formats {}", path.display(), format_names())]
    UnknownFormat {
        /// The path of the image.
        path: PathBuf,
    },
}

impl ImageFileError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Unusable { source, .. } => code_of_disk_error(source),
            Self::UnknownFormat { .. } => ErrorCode::ImageNotUsable,
        }
    }
}

/// Writes the content of an image to a new sparse raw file. `referenced` contains the files that
/// the image may refer to.
///
/// # Errors
///
/// Fails if the image cannot be used, if the raw file exists or cannot be written, or once
/// `is_wanted` returns false. On failure, no new file remains.
pub fn convert_image(
    image: &Path,
    format: ImageFormat,
    referenced: &[PathBuf],
    raw: &Path,
    is_wanted: impl Fn() -> bool,
) -> Result<(), ImageFileError> {
    let converted = kiln_block::convert_image(image, format, referenced, raw, is_wanted);
    converted.map_err(|source| unusable(image, source))
}

/// Reads the format of an image and the properties in its header. Without `format`, the signature
/// in the file determines the format, which is unreliable for an image from an untrusted guest.
///
/// # Errors
///
/// Fails if the image cannot be used, or if its format is unknown.
pub fn inspect_image(
    path: &Path,
    format: Option<ImageFormat>,
) -> Result<(ImageFormat, ImageOutline), ImageFileError> {
    let image = Image::open(path, ImageAccess::ReadOnly);
    let image = image.map_err(|source| unusable(path, source.into()))?;
    let format = format.or_else(|| ImageFormat::suggested_by(image.file()));
    let Some(format) = format else {
        return Err(ImageFileError::UnknownFormat {
            path: path.to_owned(),
        });
    };
    let outline = ImageOutline::read(format, image.file());
    let outline = outline.map_err(|source: FormatError| unusable(path, source.into()))?;
    Ok((format, outline))
}

/// Returns the error for an image.
fn unusable(path: &Path, source: DiskError) -> ImageFileError {
    ImageFileError::Unusable {
        path: path.to_owned(),
        source,
    }
}

/// Returns the names of all formats.
fn format_names() -> String {
    ImageFormat::ALL.map(ImageFormat::name).join(", ")
}
