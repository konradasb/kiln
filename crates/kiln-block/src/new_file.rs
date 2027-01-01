//! New files with the data of a disk.

use std::fs::File;
use std::path::Path;

use kiln_file_sync::NewFileError;

use crate::DiskError;
use crate::overlay_file::MODE;

/// Creates a file, and passes it to `write`, which makes the content durable. See
/// [`kiln_file_sync::write_new_file`].
pub(crate) fn write_new_file(
    path: &Path,
    write: impl FnOnce(&File) -> Result<(), DiskError>,
) -> Result<(), DiskError> {
    kiln_file_sync::write_new_file(path, MODE, write).map_err(|error| match error {
        NewFileError::Create(source) => DiskError::Create {
            path: path.to_owned(),
            source,
        },
        NewFileError::Write(error) => error,
    })
}
