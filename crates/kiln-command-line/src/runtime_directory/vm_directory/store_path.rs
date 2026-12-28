//! The file with the path of the image store that a VM belongs to.
//!
//! The store contains the record of the VM, and its files if it is from a container image. The
//! environment of a command can select another store than that of the command that created the VM.
//! The directory of the VM therefore names its store.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use kiln_error_codes::ErrorCode;
use kiln_image_store::ImageStore;
use rustix::fs::OFlags;
use rustix::process::geteuid;

use crate::failure::Failure;
use crate::runtime_directory::not_usable;

/// The maximum size of a path in Linux, in bytes.
const MAX_PATH: u64 = 4096;

/// Reads the file at `path`, or returns `None` if it does not exist.
pub(super) fn read(path: &Path) -> Result<Option<ImageStore>, Failure> {
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path);
    match file {
        Ok(file) => checked_store(file, path).map(Some),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(not_usable(path, &error)),
    }
}

/// Returns the store in an open file. Commands create and remove files in this store, so the file
/// must be from the current user, and complete.
fn checked_store(file: File, path: &Path) -> Result<ImageStore, Failure> {
    let failed = |error| not_usable(path, &error);
    let metadata = file.metadata().map_err(failed)?;
    if metadata.uid() != geteuid().as_raw() {
        return Err(Failure {
            code: ErrorCode::RuntimeDirectoryNotUsable,
            detail: format!("{} belongs to another user", path.display()),
            fix: Some(format!(
                "run the command as the user with the ID {}",
                metadata.uid()
            )),
        });
    }
    let mut content = Vec::new();
    if metadata.is_file() && metadata.len() <= MAX_PATH {
        file.take(MAX_PATH)
            .read_to_end(&mut content)
            .map_err(failed)?;
    }
    let is_complete = !content.contains(&0);
    let directory = PathBuf::from(OsString::from_vec(content));
    if is_complete && directory.is_absolute() {
        return Ok(ImageStore::new(directory));
    }
    Err(Failure {
        code: ErrorCode::RuntimeDirectoryNotUsable,
        detail: format!("{} does not contain an absolute path", path.display()),
        fix: Some(
            "write the path of the image store of the VM to this file, or delete the file and set \
             `KILN_IMAGES` to this path"
                .to_owned(),
        ),
    })
}

/// Writes the path of a store to the file at `path`. `unfinished` is the path of a temporary file.
pub(super) fn write(path: &Path, unfinished: &Path, store: &ImageStore) -> Result<(), Failure> {
    let write = || -> io::Result<()> {
        let mut options = OpenOptions::new();
        let options = options.write(true).create(true).truncate(true).mode(0o600);
        let mut file = options.open(unfinished)?;
        file.write_all(store.directory().as_os_str().as_bytes())?;
        // The rename is atomic, so a reader never finds an incomplete file.
        fs::rename(unfinished, path)
    };
    write().map_err(|error| not_usable(path, &error))
}
