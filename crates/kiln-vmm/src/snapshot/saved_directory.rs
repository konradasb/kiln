//! A snapshot directory whose files are read, at a path or behind a passed file descriptor.
//!
//! A program can open a directory that the Kiln process cannot reach, for example because it is
//! outside its jail. Kiln then opens the files relative to the descriptor. Snapshots are untrusted,
//! so a symbolic link cannot lead out of such a directory: the jail would not stop it.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};

use rustix::fs::{FileType, Mode, OFlags, ResolveFlags, fcntl_setfl, fstat, open, openat2};

use super::RestoreError;
use crate::PassedFiles;

/// A snapshot directory.
#[derive(Debug)]
pub(super) struct SavedDirectory {
    /// The path, which is `/dev/fd/N` for a passed directory.
    path: PathBuf,
    /// The passed directory.
    passed: Option<OwnedFd>,
}

/// A file that has to be opened again by its path.
#[derive(Debug)]
pub(super) struct ReopenableFile {
    /// The path.
    pub(super) path: PathBuf,
    /// The file to which the path refers, if it is a path of a file descriptor. It must stay open
    /// until the last use of the path.
    pub(super) open: Option<File>,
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

    /// Returns whether the directory was passed as a descriptor.
    pub(super) fn is_passed(&self) -> bool {
        self.passed.is_some()
    }

    /// Returns the path of the directory.
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the path of a file, for error messages.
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
        // Without `NONBLOCK`, the open of a FIFO would block until it has a writer.
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let opened = match &self.passed {
            None => open(&path, flags, Mode::empty()),
            Some(directory) => {
                openat2(directory, name, flags, Mode::empty(), ResolveFlags::BENEATH)
            }
        };
        let file = opened.map_err(io::Error::from);
        let file = file.map_err(cannot_open(&path))?;
        if file_type(&file).map_err(cannot_open(&path))? != FileType::RegularFile {
            let error = io::Error::new(io::ErrorKind::InvalidInput, "not a regular file");
            return Err(cannot_open(&path)(error));
        }
        // Otherwise io_uring would fail requests for data that is not in the page cache.
        let cleared = fcntl_setfl(&file, OFlags::empty()).map_err(io::Error::from);
        cleared.map_err(cannot_open(&path))?;
        Ok(File::from(file))
    }

    /// Returns a file that is opened again by its path. A file at an ordinary path is not opened
    /// here.
    ///
    /// # Errors
    ///
    /// Fails if a file in a passed directory cannot be opened.
    pub(super) fn reopenable(&self, name: &str) -> Result<ReopenableFile, RestoreError> {
        if !self.is_passed() {
            return Ok(ReopenableFile {
                path: self.path_of(name),
                open: None,
            });
        }
        let file = self.open(name)?;
        Ok(ReopenableFile {
            path: format!("/proc/self/fd/{}", file.as_raw_fd()).into(),
            open: Some(file),
        })
    }
}

/// Returns whether an open file is a directory.
pub(super) fn is_directory(file: &OwnedFd) -> io::Result<bool> {
    Ok(file_type(file)? == FileType::Directory)
}

/// Returns the type of an open file.
fn file_type(file: &OwnedFd) -> io::Result<FileType> {
    Ok(FileType::from_raw_mode(fstat(file)?.st_mode))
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

    use rustix::fs::{CWD, mkfifoat};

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
            let ReopenableFile { path, open } = passed.reopenable(name).unwrap();
            let mut again = File::open(path).unwrap();
            again.read_to_string(&mut content).unwrap();
            drop(open);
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
        let ordinary = SavedDirectory::find(Path::new("/tmp"), &files).unwrap();
        assert!(!ordinary.is_passed());
    }
}
