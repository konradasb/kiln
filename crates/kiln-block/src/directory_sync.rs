//! Durability of the name of a new file. A sync of the file does not cover its name: without a sync
//! of the directory, the file can be missing after a crash of the host.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::Path;

use rustix::io::Errno;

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
pub(crate) fn sync_directory_if_possible(path: &Path) -> io::Result<()> {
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
