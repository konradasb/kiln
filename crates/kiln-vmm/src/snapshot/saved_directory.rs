//! A snapshot directory whose files are read, at a path or behind passed file descriptors.
//!
//! A program can open a directory that the Kiln process cannot reach, for example because it is
//! outside its jail. Kiln then opens the files relative to the descriptor. Snapshots are untrusted,
//! so a symbolic link cannot lead out of such a directory: the jail would not stop it.
//!
//! The program can also open each file itself, if the user of the Kiln process has no permission to
//! read them. Such a file can be the same open file as that of the program and of other VMs. They
//! then share its offset, so files are read by position.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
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
    /// The files that were passed separately, by their names in the directory.
    files: BTreeMap<OsString, SeparateFile>,
}

/// A file of a snapshot that was passed separately.
#[derive(Debug)]
struct SeparateFile {
    /// The path that refers to the passed file, such as `/dev/fd/5`.
    path: PathBuf,
    /// The file.
    file: File,
}

/// A reader of a file from its start, which neither uses nor changes the offset of the open file.
#[derive(Debug)]
pub(super) struct FromStart {
    /// The file.
    file: File,
    /// The position of the next byte.
    position: u64,
}

impl Read for FromStart {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.file.read_at(buffer, self.position)?;
        let read = u64::try_from(count).unwrap_or(u64::MAX);
        self.position = self.position.saturating_add(read);
        Ok(count)
    }
}

impl SavedDirectory {
    /// Returns the directory at a path.
    pub(super) fn at(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            passed: None,
            files: BTreeMap::new(),
        }
    }

    /// Returns the directory at a path, which can refer to a descriptor in `passed`. Files in
    /// `passed` can also replace some or all files of the directory, which then need not exist.
    ///
    /// # Errors
    ///
    /// Fails if a descriptor was not passed, if that of the directory is not one of a directory, or
    /// if another one is not that of a regular file that is open for reading only.
    pub(super) fn find(path: &Path, passed: &PassedFiles) -> Result<Self, RestoreError> {
        let directory = passed.duplicate(path).map_err(cannot_open(path))?;
        if let Some(file) = &directory
            && !is_directory(file).map_err(cannot_open(path))?
        {
            return Err(cannot_open(path)(io::ErrorKind::NotADirectory.into()));
        }
        let files = passed.replaced_in(path).map(|(name, replacement)| {
            let file = passed.open_unchanging(replacement);
            let file = SeparateFile {
                path: replacement.to_owned(),
                file: file.map_err(cannot_open(&path.join(name)))?,
            };
            Ok((name.to_owned(), file))
        });
        Ok(Self {
            path: path.to_owned(),
            passed: directory,
            files: files.collect::<Result<_, RestoreError>>()?,
        })
    }

    /// Returns the path of the directory.
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the path of a file, for error messages.
    pub(super) fn path_of(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Returns the path with which a machine can open a file as a layer of a disk. If the file or
    /// the directory was passed, the machine needs the same passed files.
    pub(super) fn layer_path(&self, name: &str) -> PathBuf {
        match self.files.get(OsStr::new(name)) {
            Some(separate) => separate.path.clone(),
            None => self.path_of(name),
        }
    }

    /// Opens a regular file for reading by position. The offset of the open file can have any
    /// value.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be opened, or is not a regular file.
    pub(super) fn open(&self, name: &str) -> Result<File, RestoreError> {
        let path = self.path_of(name);
        let opened = match (self.files.get(OsStr::new(name)), &self.passed) {
            (Some(separate), _) => separate.file.try_clone(),
            (None, None) => open_regular(&path, PageCache::Used),
            (None, Some(directory)) => open_regular_in(directory, Path::new(name), PageCache::Used),
        };
        opened.map_err(cannot_open(&path))
    }

    /// Opens a regular file for reading from its start.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::open`].
    pub(super) fn read(&self, name: &str) -> Result<FromStart, RestoreError> {
        let file = self.open(name)?;
        Ok(FromStart { file, position: 0 })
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
        let files: PassedFiles = [(5, opened.into())].into_iter().collect();
        let five = Path::new("/dev/fd/5");
        for directory in [
            SavedDirectory::at(&path),
            SavedDirectory::find(five, &files).unwrap(),
        ] {
            let error = directory.open("fifo").unwrap_err().to_string();
            assert!(error.ends_with("not a regular file"), "{error}");
        }
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn separate_files_replace_those_of_a_directory() {
        let path = directory("separate");
        fs::write(path.join("memory"), "in the directory").unwrap();
        fs::write(path.join("other"), "separate").unwrap();
        let replaced = |name: &str| -> PassedFiles {
            let file = File::open(path.join("other")).unwrap();
            let files: PassedFiles = [(5, file.into())].into_iter().collect();
            files.replacing([(path.join(name), "/dev/fd/5".into())].into())
        };
        let content = |directory: &SavedDirectory, name: &str| {
            let mut content = String::new();
            let mut reader = directory.read(name).unwrap();
            reader.read_to_string(&mut content).unwrap();
            content
        };
        let saved = SavedDirectory::find(&path, &replaced("state")).unwrap();
        // The offset of the open file is the same for every reader.
        for _ in 0..2 {
            assert_eq!(content(&saved, "state"), "separate");
            assert_eq!(content(&saved, "memory"), "in the directory");
        }
        assert_eq!(saved.path_of("state"), path.join("state"));
        assert_eq!(saved.layer_path("state"), Path::new("/dev/fd/5"));
        assert_eq!(saved.layer_path("memory"), path.join("memory"));

        // The directory itself need not exist.
        let missing = Path::new("/nonexistent");
        let file = File::open(path.join("other")).unwrap();
        let files: PassedFiles = [(5, file.into())].into_iter().collect();
        let files = files.replacing([(missing.join("state"), "/dev/fd/5".into())].into());
        let saved = SavedDirectory::find(missing, &files).unwrap();
        assert_eq!(content(&saved, "state"), "separate");
        saved.open("memory").unwrap_err();

        let mut options = File::options();
        let writable = options.read(true).write(true).open(path.join("other"));
        let files: PassedFiles = [(5, writable.unwrap().into())].into_iter().collect();
        let files = files.replacing([(path.join("state"), "/dev/fd/5".into())].into());
        let error = SavedDirectory::find(&path, &files).unwrap_err().to_string();
        assert!(error.contains("/state: "), "{error}");
        assert!(error.ends_with("reading only"), "{error}");
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn a_reader_does_not_use_the_offset_of_the_open_file() {
        let path = directory("offset");
        let file = File::open(path.join("state")).unwrap();
        let mut shared = file.try_clone().unwrap();
        let mut reader = FromStart { file, position: 0 };
        let mut content = String::new();
        shared.read_exact(&mut [0; 2]).unwrap();
        reader.read_to_string(&mut content).unwrap();
        assert_eq!(content, "saved");
        content.clear();
        shared.read_to_string(&mut content).unwrap();
        assert_eq!(content, "ved");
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
