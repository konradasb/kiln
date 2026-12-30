//! Conversion of an image to a raw file, which requires no VM.

use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use kiln_image::{Image, ImageAccess};
use kiln_image_formats::{ImageFormat, convert_to_raw};

use crate::DiskError;
use crate::directory_sync::{is_unsupported, sync_directory_of};
use crate::formatted_image::FormattedImage;
use crate::overlay_file::MODE;

/// Writes the content of an image to a new raw file, in which zeros are holes. `referenced`
/// contains the files that the image may refer to. The new file and its name are durable when this
/// function returns. If the file system cannot sync directories, or if this process cannot read the
/// directory, only the content is.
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
    let mut options = OpenOptions::new();
    let options = options.write(true).create_new(true).mode(MODE);
    let not_created = |source| DiskError::Create {
        path: raw.to_owned(),
        source,
    };
    let file = options.open(raw).map_err(not_created)?;
    // The conversion can take minutes, so an error of the directory precedes it.
    // A user can have the right to create a file in a directory, but not to open the directory.
    let is_optional = |error: &io::Error| {
        is_unsupported(error) || error.kind() == io::ErrorKind::PermissionDenied
    };
    let synced = match sync_directory_of(raw) {
        Err(error) if !is_optional(&error) => Err(not_created(error)),
        _ => Ok(()),
    };
    let files = formatted.files(&image);
    let converted =
        synced.and_then(|()| Ok(convert_to_raw(formatted.map(), &files, &file, is_wanted)?));
    converted.inspect_err(|_| {
        let _ = fs::remove_file(raw);
    })
}
