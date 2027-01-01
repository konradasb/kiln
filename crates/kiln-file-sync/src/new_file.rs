//! Durability of a new file and its name. A sync of the file does not cover its name: without a
//! sync of the directory, the file can be missing after a crash of the host.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process;

use rustix::io::Errno;

use crate::{move_to_free_path, sync_all};

/// The maximum number of temporary names that are tried after the first.
const MAX_NAMES: u32 = 1000;

/// Error of [`write_new_file`].
#[derive(Debug)]
pub enum NewFileError<E> {
    /// The file exists, cannot be created, or its name cannot be made durable.
    Create(io::Error),
    /// The content cannot be written.
    Write(E),
}

/// Creates a file with the permissions `mode`, and passes it to `write`, which makes the content
/// durable. The name is durable too, unless the file system cannot sync directories, or this
/// process may not open the directory.
///
/// The file has a temporary name in the same directory until its content is durable. If this
/// process is killed or the host crashes, a partial file never has the final name.
///
/// # Errors
///
/// Fails if the file exists, if it cannot be created, or if `write` fails. No new file remains.
pub fn write_new_file<E>(
    path: &Path,
    mode: u32,
    write: impl FnOnce(&File) -> Result<(), E>,
) -> Result<(), NewFileError<E>> {
    let not_created = NewFileError::Create;
    // The write can take minutes, so an existing file and an error of the directory precede it.
    if path.symlink_metadata().is_ok() {
        return Err(not_created(ErrorKind::AlreadyExists.into()));
    }
    let (file, unfinished) = create_beside(path, mode).map_err(not_created)?;
    let finish = || {
        sync_directory_if_possible(path).map_err(not_created)?;
        write(&file).map_err(NewFileError::Write)?;
        move_to_free_path(&unfinished, path).map_err(not_created)
    };
    finish().inspect_err(|_| {
        let _ = fs::remove_file(&unfinished);
    })?;
    sync_directory_if_possible(path)
        .map_err(not_created)
        .inspect_err(|_| {
            let _ = fs::remove_file(path);
        })
}

/// Creates a file with a temporary name beside this path. Returns the file and the name.
fn create_beside(path: &Path, mode: u32) -> io::Result<(File, PathBuf)> {
    let mut number = 0_u32;
    loop {
        // A killed process with the same ID, which is common in containers, can have left a file.
        let unfinished = path.with_added_extension(format!("{}-{number}.partial", process::id()));
        let mut options = OpenOptions::new();
        let options = options.write(true).create_new(true).mode(mode);
        match options.open(&unfinished) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists && number < MAX_NAMES => {
                number = number.saturating_add(1);
            }
            result => return Ok((result?, unfinished)),
        }
    }
}

/// Makes the name of a new file durable.
///
/// # Errors
///
/// Fails if this process cannot read the directory, if the sync fails, or if the file system does
/// not support the sync of a directory.
pub fn sync_directory_of(path: &Path) -> io::Result<()> {
    let directory = match path.parent() {
        Some(directory) if directory != Path::new("") => directory,
        _ => Path::new("."),
    };
    sync_all(&File::open(directory)?)
}

/// Like [`sync_directory_of`], but succeeds if the file system cannot sync directories, or if this
/// process may not open the directory. A user can still have the right to create files in it.
///
/// # Errors
///
/// Fails if the directory does not exist, or if the sync fails.
pub fn sync_directory_if_possible(path: &Path) -> io::Result<()> {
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
    fn a_new_file_has_its_name_only_once_it_is_complete() {
        let directory = TestDirectory::new("new-file");
        let path = directory.join("new");
        let names = || {
            let entries = fs::read_dir(&*directory).unwrap();
            let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
            names.collect::<Vec<_>>()
        };
        let lost = write_new_file(&path, 0o600, |_| Err("lost"));
        assert!(matches!(lost, Err(NewFileError::Write("lost"))));
        assert_eq!(names(), [""; 0]);

        // A killed process with the same ID has left a file.
        let abandoned = format!("new.{}-0.partial", process::id());
        fs::write(directory.join(&abandoned), "").unwrap();
        write_new_file::<()>(&path, 0o600, |_| {
            assert!(!path.exists());
            Ok(())
        })
        .unwrap();
        fs::remove_file(directory.join(&abandoned)).unwrap();
        assert_eq!(names(), ["new"]);

        // An existing file is refused before the write, and a later one is not replaced.
        write_new_file::<()>(&path, 0o600, |_| unreachable!()).unwrap_err();
        fs::remove_file(&path).unwrap();
        let replaced = write_new_file::<()>(&path, 0o600, |_| {
            fs::write(&path, "other").unwrap();
            Ok(())
        });
        assert!(
            matches!(&replaced, Err(NewFileError::Create(source)) if source.kind() == ErrorKind::AlreadyExists),
            "{replaced:?}"
        );
        assert_eq!(names(), ["new"]);
        assert_eq!(fs::read(&path).unwrap(), b"other");
    }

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
