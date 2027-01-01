//! Conversion of an image to a raw file, which requires no VM.

use std::path::{Path, PathBuf};

use kiln_image::{Image, ImageAccess};
use kiln_image_formats::{ImageFormat, convert_to_raw};

use crate::DiskError;
use crate::directory_sync::write_new_file;
use crate::formatted_image::FormattedImage;

/// Writes the content of an image to a new raw file, in which zeros are holes. `referenced`
/// contains the files that the image may refer to. The new file has a temporary name until it is
/// complete. The content and the name are durable when this function returns. If the file system
/// cannot sync directories, or if this process cannot read the directory, only the content is.
///
/// # Errors
///
/// Fails if the image cannot be used, if a VM writes to it, if the file exists or cannot be
/// written, if the sync of its directory fails, or once `is_wanted` returns false. No new file
/// remains after a failure.
pub fn convert_image(
    image: &Path,
    format: ImageFormat,
    referenced: &[PathBuf],
    raw: &Path,
    is_wanted: impl Fn() -> bool,
) -> Result<(), DiskError> {
    let image = Image::open(image, ImageAccess::ReadOnly)?;
    let formatted = FormattedImage::read(&image, format, referenced)?;
    let files = formatted.files(&image);
    write_new_file(raw, |raw| {
        Ok(convert_to_raw(formatted.map(), &files, raw, is_wanted)?)
    })
}
