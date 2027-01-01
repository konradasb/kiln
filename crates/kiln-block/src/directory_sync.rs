//! Durability of the name of a new file. A sync of the file does not cover its name: without a sync
//! of the directory, the file can be missing after a crash of the host.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use rustix::io::Errno;

use crate::DiskError;
use crate::overlay_file::MODE;

/// Creates a file, and passes it to `write`, which makes the content durable. The name is durable
/// too, unless the file system cannot sync directories, or this process may not open the directory.
/// No new file remains after an error.
pub(crate) fn write_new_file(
    path: &Path,
    write: impl FnOnce(&File) -> Result<(), DiskError>,
) -> Result<(), DiskError> {
    let not_created = |source| DiskError::Create {
        path: path.to_owned(),
        source,
    };
    let mut options = OpenOptions::new();
    let options = options.write(true).create_new(true).mode(MODE);
    let file = options.open(path).map_err(not_created)?;
    // The write can take minutes, so an error of the directory precedes it.
    let synced = sync_directory_if_possible(path).map_err(not_created);
    synced.and_then(|()| write(&file)).inspect_err(|_| {
        let _ = fs::remove_file(path);
    })
}

/// Makes the name of a new file durable.
///
/// # Errors
///
/// Fails if this process cannot read the directory, if the sync fails, or if the file system does
/// not support the sync of a directory.
pub(crate) fn sync_directory_of(path: &Path) -> io::Result<()> {
    let directory = match path.parent() {
        Some(directory) if directory != Path::new("") => directory,
        _ => Path::new("."),
    };
    kiln_file_sync::sync_all(&File::open(directory)?)
}

/// Like [`sync_directory_of`], but succeeds if the file system cannot sync directories, or if this
/// process may not open the directory. A user can still have the right to create files in it.
fn sync_directory_if_possible(path: &Path) -> io::Result<()> {
    match sync_directory_of(path) {
        Err(error) if is_unsupported(&error) || error.kind() == ErrorKind::PermissionDenied => {
            Ok(())
        }
        result => result,
    }
}

/// Returns whether the error means that the file system cannot sync directories. Some network and
/// FUSE file systems cannot. The durability of a name then depends only on the file system.
fn is_unsupported(error: &io::Error) -> bool {
    let unsupported = [Errno::INVAL, Errno::NOTSUP].map(Errno::raw_os_error);
    error
        .raw_os_error()
        .is_some_and(|code| unsupported.contains(&code))
}

#[cfg(test)]
mod tests {
    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn the_directory_of_a_file_is_synced() {
        let directory = TestDirectory::new("directory-sync");
        sync_directory_of(&directory.join("new")).unwrap();
        // The working directory.
        sync_directory_of(Path::new("new")).unwrap();
        let error = sync_directory_of(&directory.join("missing/new")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
        assert!(sync_directory_if_possible(&directory.join("missing/new")).is_err());
        assert!(!is_unsupported(&error));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_system_without_the_sync_of_directories_is_recognised() {
        let error = sync_directory_of(Path::new("/proc/new")).unwrap_err();
        assert!(is_unsupported(&error), "{error}");
        sync_directory_if_possible(Path::new("/proc/new")).unwrap();
    }
}
