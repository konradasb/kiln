//! A snapshot directory whose files are read, at a path or behind a passed file descriptor.
//!
//! A program can open a directory that the Kiln process cannot reach, for example because it is
//! outside its jail. Kiln then opens the files relative to the descriptor. Snapshots are untrusted,
//! so a symbolic link cannot lead out of such a directory: the jail would not stop it.

use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::FileType;

use super::RestoreError;
use crate::PassedFiles;
use crate::regular_files::{file_type, open_regular, open_regular_in};
use kiln_image::PageCache;

/// A snapshot directory.
#[derive(Debug)]
pub(super) struct SavedDirectory {
    /// The path, which is `/dev/fd/N` for a passed directory.
    path: PathBuf,
    /// The passed directory.
    passed: Option<OwnedFd>,
}

impl SavedDirectory {
    /// Returns the directory at a path.
    pub(super) fn at(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            passed: None,
        }
    }

    /// Returns the directory at a path, which can refer to a descriptor in `passed`.
    ///
    /// # Errors
    ///
    /// Fails if the descriptor was not passed, or is not that of a directory.
    pub(super) fn find(path: &Path, passed: &PassedFiles) -> Result<Self, RestoreError> {
        let passed = passed.duplicate(path).map_err(cannot_open(path))?;
        if let Some(file) = &passed
            && !is_directory(file).map_err(cannot_open(path))?
        {
            return Err(cannot_open(path)(io::ErrorKind::NotADirectory.into()));
        }
        Ok(Self {
            path: path.to_owned(),
            passed,
        })
    }

    /// Returns a passed directory. `path` is for error messages.
    pub(super) fn passed(path: &Path, directory: OwnedFd) -> Self {
        Self {
            path: path.to_owned(),
            passed: Some(directory),
        }
    }

    /// Returns the path of the directory.
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the path of a file. In a passed directory, only a machine with the same passed files
    /// can open it, as a layer of a disk.
    pub(super) fn path_of(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Opens a regular file for reading.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be opened, or is not a regular file.
    pub(super) fn open(&self, name: &str) -> Result<File, RestoreError> {
        let path = self.path_of(name);
        let opened = match &self.passed {
            None => open_regular(&path, PageCache::Used),
            Some(directory) => open_regular_in(directory, Path::new(name), PageCache::Used),
        };
        opened.map_err(cannot_open(&path))
    }
}

/// Returns whether an open file is a directory.
pub(super) fn is_directory(file: &OwnedFd) -> io::Result<bool> {
    Ok(file_type(file)? == FileType::Directory)
}

/// Returns the error for a file that cannot be opened or read.
pub(super) fn cannot_open(path: &Path) -> impl FnOnce(io::Error) -> RestoreError {
    let path = path.to_owned();
    move |source| RestoreError::Open { path, source }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::unix::fs::symlink;
    use std::{env, fs, process};

    use rustix::fs::{CWD, Mode, mkfifoat};

    use super::*;

    /// Creates a directory with the file `state` and symbolic links.
    fn directory(name: &str) -> PathBuf {
        let path = env::temp_dir().join(format!("kiln-saved-{name}-{}", process::id()));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("state"), "saved").unwrap();
        symlink("state", path.join("inside")).unwrap();
        symlink("../../etc/passwd", path.join("above")).unwrap();
        symlink("/etc/passwd", path.join("absolute")).unwrap();
        path
    }

    #[test]
    fn a_link_cannot_lead_out_of_a_passed_directory() {
        let path = directory("links");
        let opened = File::open(&path).unwrap();
        let files: PassedFiles = [(5, opened.into())].into_iter().collect();
        let five = Path::new("/dev/fd/5");
        let passed = SavedDirectory::find(five, &files).unwrap();
        for name in ["state", "inside"] {
            let mut content = String::new();
            let mut opened = passed.open(name).unwrap();
            opened.read_to_string(&mut content).unwrap();
            assert_eq!(content, "saved");
        }
        for name in ["above", "absolute", "missing"] {
            let error = passed.open(name).unwrap_err().to_string();
            let start = format!("cannot open /dev/fd/5/{name}: ");
            assert!(error.starts_with(&start), "{error}");
        }
        // The owner of an ordinary directory decides where its links lead.
        SavedDirectory::at(&path).open("absolute").unwrap();
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn a_fifo_does_not_block() {
        let path = directory("fifo");
        mkfifoat(CWD, path.join("fifo"), Mode::RUSR | Mode::WUSR).unwrap();
        let opened = File::open(&path).unwrap();
        for directory in [
            SavedDirectory::at(&path),
            SavedDirectory::passed(&path, opened.into()),
        ] {
            let error = directory.open("fifo").unwrap_err().to_string();
            assert!(error.ends_with("not a regular file"), "{error}");
        }
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn only_a_directory_can_be_passed() {
        let null = File::open("/dev/null").unwrap();
        let files: PassedFiles = [(5, null.into())].into_iter().collect();
        for path in ["/dev/fd/5", "/dev/fd/6"] {
            SavedDirectory::find(Path::new(path), &files).unwrap_err();
        }
        SavedDirectory::find(Path::new("/tmp"), &files).unwrap();
    }
}
