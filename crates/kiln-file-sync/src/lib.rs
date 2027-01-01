//! Durable writes to files.
//!
//! On macOS, `fsync` leaves the data in the volatile cache of the drive, and `F_FULLFSYNC` does
//! not. The standard library uses only `F_FULLFSYNC`, which some file systems do not support. Its
//! `sync_all` and `sync_data` always fail there, so a lint forbids them in this workspace.

#![deny(unsafe_code)]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod new_file;
mod write_back;

use std::os::fd::AsFd;
use std::path::Path;
use std::{fs, io};

use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::{Errno, retry_on_intr};

pub use new_file::{NewFileError, sync_directory_if_possible, sync_directory_of, write_new_file};
pub use write_back::{begin_write_back, check_write_back};

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

/// Makes the content and the attributes of a file durable, or the entries of a directory.
///
/// # Errors
///
/// Fails if the host cannot write the file. The data can be lost then, and a later sync can
/// succeed nevertheless.
pub fn sync_all(file: &impl AsFd) -> io::Result<()> {
    Ok(retry_on_intr(|| system::sync_all(file.as_fd()))?)
}

/// Like [`sync_all`], but only with the attributes that are necessary to read the content.
///
/// # Errors
///
/// Fails like [`sync_all`].
pub fn sync_data(file: &impl AsFd) -> io::Result<()> {
    Ok(retry_on_intr(|| system::sync_data(file.as_fd()))?)
}

/// Renames a file, but does not replace an existing one. A new file that is written under a
/// temporary name is therefore never visible with a part of its content. The name is durable after
/// a sync of the directory.
///
/// # Errors
///
/// Fails if the new name exists, or if the host refuses the operation.
pub fn move_to_free_path(from: &Path, to: &Path) -> io::Result<()> {
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        // Some file systems, such as NFS, do not support the flag.
        Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) => {
            fs::hard_link(from, to)?;
            fs::remove_file(from)
        }
        result => Ok(result?),
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn files_and_directories_can_be_synced() {
        let directory = TestDirectory::new("file-sync");
        let file = File::create(directory.join("file")).unwrap();
        sync_all(&file).unwrap();
        sync_data(&file).unwrap();
        sync_all(&File::open(directory.join(".")).unwrap()).unwrap();
    }

    #[test]
    fn a_rename_does_not_replace_a_file() {
        let directory = TestDirectory::new("free-path");
        let [from, to] = ["from", "to"].map(|name| directory.join(name));
        fs::write(&from, "new").unwrap();
        move_to_free_path(&from, &to).unwrap();
        assert!(!from.exists());
        fs::write(&from, "newer").unwrap();
        let error = move_to_free_path(&from, &to).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&to).unwrap(), b"new");
        assert!(from.exists());
    }

    #[test]
    fn a_failure_is_reported() {
        let (reader, _writer) = io::pipe().unwrap();
        assert!(sync_all(&reader).is_err());
        assert!(sync_data(&reader).is_err());
    }
}
