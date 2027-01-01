//! The directory of a new snapshot.
//!
//! A VM process cannot open files. Its client therefore creates them, with the permissions of the
//! client.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use thiserror::Error;

/// A failure to create or write a file of a snapshot.
#[derive(Debug, Error)]
#[error("cannot write {}: {source}", path.display())]
pub struct FileError {
    /// The path of the file.
    pub path: PathBuf,
    /// The I/O error.
    pub source: io::Error,
}

/// A new directory with the files of a snapshot. Dropping the value removes the directory, unless
/// it was [kept](Self::keep).
#[derive(Debug)]
pub struct SnapshotDirectory {
    /// The path of the directory.
    path: PathBuf,
    /// The created files, with their names.
    files: Vec<(String, File)>,
    /// Whether the directory is complete, and must not be removed.
    is_kept: bool,
}

impl SnapshotDirectory {
    /// Creates the directory with files of these names. Only the current user has access, because
    /// guest memory can contain secrets.
    ///
    /// The directory entries are durable when this function returns. The syncs take a few
    /// milliseconds. They are done here, before the snapshot is requested, so that the guest is not
    /// paused during them.
    ///
    /// # Errors
    ///
    /// Fails if the directory exists already, or cannot be created.
    pub fn create(path: &Path, names: &[String]) -> Result<Self, FileError> {
        let made = DirBuilder::new().mode(0o700).create(path);
        made.map_err(of_file(path))?;
        let mut directory = Self {
            path: path.to_owned(),
            files: Vec::new(),
            is_kept: false,
        };
        for name in names {
            let path = path.join(name);
            let mut options = OpenOptions::new();
            let file = options.write(true).create_new(true).mode(0o600).open(&path);
            let file = file.map_err(of_file(&path))?;
            directory.files.push((name.clone(), file));
        }
        let parent = match path.parent() {
            Some(parent) if parent != Path::new("") => parent,
            _ => Path::new("."),
        };
        sync_entries(path)?;
        sync_entries(parent)?;
        Ok(directory)
    }

    /// Returns the files, in the order of the names passed to [`Self::create`].
    pub fn files(&self) -> impl Iterator<Item = &File> {
        self.files.iter().map(|(_, file)| file)
    }

    /// Returns the file with this name, if there is one.
    #[must_use]
    pub fn file(&self, name: &str) -> Option<&File> {
        let mut files = self.files.iter();
        files.find_map(|(known, file)| (known == name).then_some(file))
    }

    /// Returns the path of a file in the directory.
    #[must_use]
    pub fn path_of(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Writes one of the files with `write`, and syncs it.
    ///
    /// # Errors
    ///
    /// Fails if no file has this name, if `write` fails, or if the sync fails.
    pub fn write<E: From<FileError>>(
        &self,
        name: &str,
        write: impl FnOnce(&File) -> Result<(), E>,
    ) -> Result<(), E> {
        let failed = of_file(&self.path_of(name));
        let Some(file) = self.file(name) else {
            return Err(failed(io::ErrorKind::NotFound.into()).into());
        };
        write(file)?;
        Ok(kiln_file_sync::sync_all(file).map_err(failed)?)
    }

    /// Keeps the directory. All files must be complete and durable.
    pub fn keep(mut self) {
        self.is_kept = true;
    }
}

/// Adds a file to the directory of an existing snapshot. The file appears atomically, with its
/// complete content, and is durable when this function returns.
///
/// # Errors
///
/// Fails if the file or its directory entry cannot be created or synced, if `write` fails, or if
/// another process adds the same file at the same time. Of two such attempts, the later one wins.
pub fn add_file<T, E: From<FileError>>(
    directory: &Path,
    name: &str,
    write: impl FnOnce(&File) -> Result<T, E>,
) -> Result<T, E> {
    let path = directory.join(name);
    let unfinished = directory.join(format!("{name}.unfinished"));
    // An interrupted attempt leaves its file behind. The name can also be a link in a directory
    // from elsewhere, whose target must not change, so the file is always a new one.
    match fs::remove_file(&unfinished) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(of_file(&unfinished)(error).into());
        }
        _ => {}
    }
    let mut options = OpenOptions::new();
    let options = options.write(true).create_new(true).mode(0o600);
    let file = options.open(&unfinished).map_err(of_file(&unfinished))?;
    let written = write(&file).and_then(|written| {
        let synced = kiln_file_sync::sync_all(&file);
        synced.map_err(of_file(&unfinished))?;
        if !is_at(&file, &unfinished) {
            let error = io::Error::other("another process writes the same file");
            return Err(of_file(&path)(error).into());
        }
        fs::rename(&unfinished, &path).map_err(of_file(&path))?;
        sync_entries(directory)?;
        Ok(written)
    });
    written.inspect_err(|_| {
        if is_at(&file, &unfinished) {
            // A failure is harmless, because the next attempt removes the file.
            let _ = fs::remove_file(&unfinished);
        }
    })
}

/// Returns whether a path still leads to an open file, and not to that of another process.
fn is_at(file: &File, path: &Path) -> bool {
    let identity = |file: fs::Metadata| (file.dev(), file.ino());
    let (Ok(own), Ok(present)) = (file.metadata(), fs::symlink_metadata(path)) else {
        return false;
    };
    identity(own) == identity(present)
}

/// Makes the names of the files in a directory durable.
fn sync_entries(directory: &Path) -> Result<(), FileError> {
    let synced = File::open(directory).and_then(|directory| kiln_file_sync::sync_all(&directory));
    synced.map_err(of_file(directory))
}

impl Drop for SnapshotDirectory {
    fn drop(&mut self) {
        if self.is_kept {
            return;
        }
        // Remove only files that were created here. Remaining files are harmless: without a valid
        // state file, the directory is not a valid snapshot.
        for (name, _) in &self.files {
            let _ = fs::remove_file(self.path.join(name));
        }
        let _ = fs::remove_dir(&self.path);
    }
}

/// Returns a function that converts an I/O error to the error for this path.
fn of_file(path: &Path) -> impl FnOnce(io::Error) -> FileError + use<> {
    let path = path.to_owned();
    move |source| FileError { path, source }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use kiln_test_files::TestDirectory;

    use super::*;
    use crate::{MEMORY_FILE, STATE_FILE};

    #[test]
    fn only_a_complete_snapshot_is_kept() {
        let names = [STATE_FILE, MEMORY_FILE].map(str::to_owned);
        let parent = TestDirectory::new("snapshot");
        let path = parent.join("snapshot");
        drop(SnapshotDirectory::create(&path, &names).unwrap());
        assert!(!path.exists());

        let directory = SnapshotDirectory::create(&path, &names).unwrap();
        for mut file in directory.files() {
            file.write_all(b"x").unwrap();
        }
        directory.keep();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o700);
        assert_eq!(mode(&path.join(MEMORY_FILE)), 0o600);

        // A second snapshot with the same path does not change the directory.
        let error = SnapshotDirectory::create(&path, &names).unwrap_err();
        assert_eq!(error.source.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(path.join(STATE_FILE)).unwrap(), b"x");
    }

    #[test]
    fn an_added_file_does_not_replace_the_target_of_a_link() {
        let path = TestDirectory::new("added-file");
        let other = path.join("other");
        fs::write(&other, "unrelated").unwrap();
        let unfinished = path.join("working-set.unfinished");
        symlink("other", &unfinished).unwrap();
        let add = |content: &[u8]| {
            add_file(&path, "working-set", |mut file| {
                file.write_all(content).map_err(of_file(&path))
            })
        };
        add(b"first").unwrap();
        assert_eq!(fs::read(&other).unwrap(), b"unrelated");
        assert_eq!(fs::read(path.join("working-set")).unwrap(), b"first");

        // The process was killed during an earlier attempt.
        fs::write(&unfinished, "incomplete").unwrap();
        add(b"next").unwrap();
        assert_eq!(fs::read(path.join("working-set")).unwrap(), b"next");
        assert!(!unfinished.exists());
    }

    #[test]
    fn an_added_file_is_never_that_of_a_concurrent_attempt() {
        let path = TestDirectory::new("added-concurrently");
        let (added, unfinished) = (path.join("file"), path.join("file.unfinished"));
        for is_written in [true, false] {
            let result = add_file(&path, "file", |_| {
                // Another process begins, and has not written everything yet.
                fs::remove_file(&unfinished).unwrap();
                fs::write(&unfinished, "incomplete").unwrap();
                let failure = of_file(&path)(io::ErrorKind::Other.into());
                is_written.then_some(()).ok_or(failure)
            });
            result.unwrap_err();
            assert!(!added.exists());
            assert_eq!(fs::read(&unfinished).unwrap(), b"incomplete");
        }
    }
}
