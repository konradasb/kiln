//! Conversion of an image to a raw file, which requires no VM.

use std::fs::{self, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use kiln_image::{Image, ImageAccess};
use kiln_image_formats::{ImageFormat, convert_to_raw};

use crate::DiskError;
use crate::formatted_image::FormattedImage;
use crate::overlay_file::MODE;

/// Writes the content of an image to a new raw file, in which zeros are holes. `referenced`
/// contains the files that the image may refer to. The new file is durable when this function
/// returns.
///
/// # Errors
///
/// Fails if the image cannot be used, if a VM writes to it, if the file exists or cannot be
/// written, or once `is_wanted` returns false. No new file remains after a failure.
pub fn convert_image(
    image: &Path,
    format: ImageFormat,
    referenced: &[PathBuf],
    raw: &Path,
    is_wanted: impl Fn() -> bool,
) -> Result<(), DiskError> {
    let image = Image::open(image, ImageAccess::ReadOnly)?;
    let formatted = FormattedImage::read(&image, format, referenced)?;
    let mut options = OpenOptions::new();
    let options = options.write(true).create_new(true).mode(MODE);
    let file = options.open(raw).map_err(|source| DiskError::Create {
        path: raw.to_owned(),
        source,
    })?;
    let files = formatted.files(&image);
    convert_to_raw(formatted.map(), &files, &file, is_wanted).inspect_err(|_| {
        let _ = fs::remove_file(raw);
    })?;
    Ok(())
}
