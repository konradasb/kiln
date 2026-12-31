//! Passed file descriptors, which a spec refers to with paths such as `/dev/fd/5`.
//!
//! Most resources need only one descriptor, so the machine duplicates the passed one. This also
//! works for sockets, for tap devices, and for files that this process has no permission to open.
//!
//! Disks and overlays are opened twice, so they are opened again, on Linux through `/proc/self/fd`.
//! The new open file description also has its own lock, offset and flags, which the sender of the
//! descriptor does not share. This process may be unable to open an image or a layer again, for
//! example in a jail. It then uses the passed descriptor itself.
//!
//! A layer can also be a file in a passed directory. The directory is untrusted: see
//! [`open_regular_in`].
//!
//! The files of a snapshot have no path of their own in a request. Passed files can therefore
//! replace the files at given paths. All of them, like layers, must be open for reading only.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kiln_block::LayerFile;
use kiln_image::{ImageError, PageCache};
use kiln_spec::PassedPath;
use rustix::fs::{OFlags, fcntl_getfl};

use crate::regular_files::{open_regular, open_regular_in, require_regular};
use crate::system;

/// The passed file descriptors, by the numbers in the spec. The numbers are only names, and can
/// differ from the actual numbers in this process.
#[derive(Debug, Default)]
pub struct PassedFiles {
    /// The descriptors.
    descriptors: BTreeMap<u32, OwnedFd>,
    /// The paths of snapshot files that passed files replace. Each value refers to a descriptor.
    replaced: BTreeMap<PathBuf, PathBuf>,
}

/// The required access to a file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Use {
    /// Reading a file, or looking up files in a directory.
    Read,
    /// Reading and writing.
    Write,
}

impl PassedFiles {
    /// Replaces the files of snapshots at these paths by passed files. Each value is a path such as
    /// `/dev/fd/5`. The other files of the snapshots are opened by their paths.
    #[must_use]
    pub fn replacing(self, replaced: BTreeMap<PathBuf, PathBuf>) -> Self {
        Self { replaced, ..self }
    }

    /// Returns the passed files that replace files in this directory, by the names of the replaced
    /// files.
    pub(crate) fn replaced_in(&self, directory: &Path) -> impl Iterator<Item = (&OsStr, &Path)> {
        let replaced = self.replaced.iter();
        replaced.filter_map(move |(path, passed)| {
            let is_inside = path.parent() == Some(directory);
            Some((path.file_name().filter(|_| is_inside)?, &**passed))
        })
    }

    /// Opens the passed file that `path` refers to, for reading. The file never changes, like a
    /// layer. The offset of the returned file can be shared with the client.
    ///
    /// # Errors
    ///
    /// Fails if `path` does not refer to a passed file, or if the file is not a regular one that is
    /// open for reading only.
    pub(crate) fn open_unchanging(&self, path: &Path) -> io::Result<File> {
        let file = self.find(path)?.ok_or_else(|| {
            let problem = format!("{} is not a passed file", path.display());
            io::Error::new(ErrorKind::InvalidInput, problem)
        })?;
        open_unchanging(file, PageCache::Used)
    }

    /// Returns a duplicate of the descriptor that `path` refers to, or `None` for an ordinary path.
    ///
    /// # Errors
    ///
    /// Fails if this descriptor was not passed, or if this process has reached its limit of open
    /// files.
    pub fn duplicate(&self, path: &Path) -> io::Result<Option<OwnedFd>> {
        let file = self.find(path)?;
        file.map(|file| file.try_clone_to_owned()).transpose()
    }

    /// Returns a path with which this process can open the files of a directory.
    ///
    /// # Errors
    ///
    /// Fails if `path` refers to a descriptor that was not passed.
    pub(crate) fn directory<'path>(&self, path: &'path Path) -> io::Result<Cow<'path, Path>> {
        self.reopenable(path, Use::Read)
    }

    /// Returns a path with which the file can be opened again. An ordinary path is returned
    /// unchanged.
    ///
    /// # Errors
    ///
    /// Fails if the descriptor was not passed, if its access mode does not allow this use, or if
    /// the file has no path.
    pub(super) fn reopenable<'path>(
        &self,
        path: &'path Path,
        purpose: Use,
    ) -> io::Result<Cow<'path, Path>> {
        Ok(match self.find_for(path, purpose)? {
            Some(file) => Cow::Owned(system::path_of(file)?),
            None => Cow::Borrowed(path),
        })
    }

    /// Returns the descriptor that `path` refers to, or `None` for an ordinary path.
    ///
    /// # Errors
    ///
    /// Fails if the descriptor was not passed, or if its access mode does not allow this use. The
    /// check is necessary because this process may have more permissions than the caller intended
    /// to grant with the descriptor.
    pub(super) fn find_for(&self, path: &Path, purpose: Use) -> io::Result<Option<BorrowedFd<'_>>> {
        let Some(file) = self.find(path)? else {
            return Ok(None);
        };
        let mode = fcntl_getfl(file)? & OFlags::ACCMODE;
        let problem = match purpose {
            Use::Read if mode == OFlags::WRONLY => Some("the descriptor is not open for reading"),
            Use::Write if mode != OFlags::RDWR => {
                Some("the descriptor is not open for reading and writing")
            }
            Use::Read | Use::Write => None,
        };
        if let Some(problem) = problem {
            return Err(io::Error::new(ErrorKind::PermissionDenied, problem));
        }
        Ok(Some(file))
    }

    /// Returns the layer of a disk that `path` refers to: an ordinary path, a passed file, or a
    /// file in a passed directory.
    ///
    /// # Errors
    ///
    /// Fails if the descriptor was not passed, if a passed file is not open for reading only, or if
    /// the file in the directory cannot be opened.
    pub(super) fn layer(
        &self,
        path: &Path,
        page_cache: PageCache,
    ) -> Result<LayerFile, ImageError> {
        let Some(PassedPath { descriptor, file }) = PassedPath::parse(path) else {
            return Ok(LayerFile::At(path.to_owned()));
        };
        let passed = self.get(descriptor).map_err(ImageError::Open)?;
        let layer = match file {
            Some(name) => open_regular_in(passed, name, page_cache),
            None => open_unchanging(passed, page_cache),
        };
        let layer = layer.map_err(|error| match page_cache.cause_of(&error) {
            Some(cause) => cause.into(),
            None => ImageError::Open(error),
        })?;
        Ok(LayerFile::Open {
            path: path.to_owned(),
            file: Arc::new(layer),
        })
    }

    /// Returns the descriptor that `path` refers to, or `None` for an ordinary path.
    fn find(&self, path: &Path) -> io::Result<Option<BorrowedFd<'_>>> {
        let Some(PassedPath { descriptor, file }) = PassedPath::parse(path) else {
            return Ok(None);
        };
        if file.is_some() {
            let problem = "only a layer of a disk can be a file in a passed directory";
            return Err(io::Error::new(ErrorKind::InvalidInput, problem));
        }
        self.get(descriptor).map(Some)
    }

    /// Returns the descriptor with this number.
    fn get(&self, number: u32) -> io::Result<BorrowedFd<'_>> {
        let file = self.descriptors.get(&number).ok_or_else(|| {
            let detail = format!("file descriptor {number} was not passed");
            io::Error::new(ErrorKind::NotFound, detail)
        })?;
        Ok(file.as_fd())
    }
}

/// Opens the layer or the snapshot file behind a passed descriptor again. If this process cannot
/// open it, returns a duplicate of the descriptor.
///
/// # Errors
///
/// Fails if the file is not a regular one, or if the descriptor allows writes. The file never
/// changes, and other VMs can depend on it.
fn open_unchanging(file: BorrowedFd<'_>, page_cache: PageCache) -> io::Result<File> {
    require_regular(file)?;
    let flags = fcntl_getfl(file)?;
    if flags & OFlags::ACCMODE != OFlags::RDONLY {
        let problem = "the descriptor of a layer or a snapshot file must be open for reading only";
        return Err(io::Error::new(ErrorKind::PermissionDenied, problem));
    }
    match system::path_of(file).and_then(|path| open_regular(&path, page_cache)) {
        Err(error) if is_out_of_reach(&error) && !system::is_only_a_path(flags) => {
            Ok(file.try_clone_to_owned()?.into())
        }
        opened => opened,
    }
}

/// Returns whether the failure to open a file does not rule out the use of its passed descriptor.
/// This process may lack the permission to open the file, or `/proc`, for example in a jail.
pub(super) fn is_out_of_reach(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::PermissionDenied | ErrorKind::NotFound
    )
}

impl FromIterator<(u32, OwnedFd)> for PassedFiles {
    fn from_iter<I: IntoIterator<Item = (u32, OwnedFd)>>(files: I) -> Self {
        Self {
            descriptors: files.into_iter().collect(),
            replaced: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::{env, fs, process};

    use kiln_test_files::TestDirectory;

    use super::*;

    /// Passes a file as number 5.
    fn passed(file: File) -> PassedFiles {
        [(5, file.into())].into_iter().collect()
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_path_can_refer_to_a_passed_descriptor() {
        let files = passed(File::open("/proc/self/comm").unwrap());
        let five = Path::new("/dev/fd/5");
        let duplicate = files.duplicate(five).unwrap().unwrap();
        let mut content = String::new();
        File::from(duplicate).read_to_string(&mut content).unwrap();
        assert_ne!(content, "");
        // The number in the spec differs from the actual descriptor.
        let path = files.reopenable(five, Use::Read).unwrap();
        assert!(path.starts_with("/proc/self/fd"), "{path:?}");
        File::open(path).unwrap();
    }

    /// Otherwise, two VMs that receive the same descriptor could write to the same image.
    #[test]
    fn a_passed_file_is_opened_again_with_its_own_lock_and_mode() {
        let directory = TestDirectory::new("opened-again");
        let mut options = File::options();
        let options = options.read(true).write(true).create(true);
        let file = options.open(directory.join("image")).unwrap();
        let files = passed(file.try_clone().unwrap());
        let path = files.reopenable(Path::new("/dev/fd/5"), Use::Write);
        let again = File::open(path.unwrap()).unwrap();
        let mode = fcntl_getfl(&again).unwrap() & OFlags::ACCMODE;
        assert_eq!(mode, OFlags::RDONLY);
        file.try_lock().unwrap();
        again.try_lock().unwrap_err();
    }

    #[test]
    fn a_file_can_be_created_in_a_passed_directory() {
        let directory = TestDirectory::new("created-in-passed");
        let files = passed(File::open(directory.join("")).unwrap());
        let path = files.directory(Path::new("/dev/fd/5")).unwrap();
        fs::write(path.join("new"), "content").unwrap();
        let content = fs::read_to_string(directory.join("new"));
        assert_eq!(content.unwrap(), "content");
    }

    #[test]
    fn an_ordinary_path_is_unchanged() {
        let files = PassedFiles::default();
        let path = Path::new("/dev/kvm");
        assert!(files.duplicate(path).unwrap().is_none());
        assert_eq!(files.reopenable(path, Use::Write).unwrap(), path);
    }

    #[test]
    fn a_descriptor_that_was_not_passed_is_refused() {
        // Every process has this descriptor.
        let error = PassedFiles::default().duplicate(Path::new("/dev/fd/0"));
        assert_eq!(error.unwrap_err().kind(), ErrorKind::NotFound);
    }

    #[test]
    fn a_layer_can_be_a_passed_file_or_a_file_in_a_passed_directory() {
        let directory = env::temp_dir().join(format!("kiln-passed-layers-{}", process::id()));
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("base"), "layer").unwrap();
        let content = |files: &PassedFiles, path: &str| -> Result<String, ImageError> {
            let layer = files.layer(Path::new(path), PageCache::Used)?;
            let LayerFile::Open { path: named, file } = layer else {
                panic!("{path} is an ordinary path");
            };
            assert_eq!(named, Path::new(path));
            // The caller does not share the open file, and therefore not its lock.
            assert_eq!(Arc::strong_count(&file), 1);
            let mut content = String::new();
            (&*file).read_to_string(&mut content).unwrap();
            Ok(content)
        };
        let in_directory = passed(File::open(&directory).unwrap());
        assert_eq!(content(&in_directory, "/dev/fd/5/base").unwrap(), "layer");
        for path in ["/dev/fd/5/../base", "/dev/fd/5//etc/passwd", "/dev/fd/5/"] {
            content(&in_directory, path).unwrap_err();
        }
        // The directory itself is no layer, and other files cannot be in it.
        content(&in_directory, "/dev/fd/5").unwrap_err();
        let inside = Path::new("/dev/fd/5/base");
        let refused = in_directory.duplicate(inside).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::InvalidInput);

        let itself = passed(File::open(directory.join("base")).unwrap());
        assert_eq!(content(&itself, "/dev/fd/5").unwrap(), "layer");
        content(&itself, "/dev/fd/5/base").unwrap_err();
        let missing = content(&itself, "/dev/fd/6/base").unwrap_err();
        assert!(missing.to_string().contains("was not passed"), "{missing}");
        let mut options = File::options();
        let writable = options.read(true).write(true).open(directory.join("base"));
        let refused = content(&passed(writable.unwrap()), "/dev/fd/5").unwrap_err();
        assert!(refused.to_string().contains("reading only"), "{refused}");
        let ordinary = in_directory
            .layer(Path::new("/base"), PageCache::Used)
            .unwrap();
        assert!(matches!(ordinary, LayerFile::At(path) if path == Path::new("/base")));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn passed_files_replace_the_files_at_their_paths() {
        let replaced = [("/a/state", "/dev/fd/5"), ("/a/b/state", "/dev/fd/6")];
        let replaced = replaced.map(|(path, passed)| (path.into(), passed.into()));
        let files = passed(File::open("/proc/self/comm").unwrap()).replacing(replaced.into());
        let names: Vec<_> = files.replaced_in(Path::new("/a")).collect();
        assert_eq!(names, [(OsStr::new("state"), Path::new("/dev/fd/5"))]);
        files.open_unchanging(Path::new("/dev/fd/5")).unwrap();
        // The second file was not passed, and the third path is an ordinary one.
        for path in ["/dev/fd/6", "/proc/self/comm"] {
            files.open_unchanging(Path::new(path)).unwrap_err();
        }
        for file in ["/dev/null", "/proc/self"] {
            let files = passed(File::open(file).unwrap());
            let refused = files.open_unchanging(Path::new("/dev/fd/5")).unwrap_err();
            assert!(refused.to_string().contains("regular file"), "{refused}");
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_layer_of_a_disk_without_the_page_cache_is_opened_with_its_own_flags() {
        let directory = Path::new("/var/tmp").join(format!("kiln-direct-{}", process::id()));
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("base"), "layer").unwrap();
        let base = File::open(directory.join("base")).unwrap();
        let itself = passed(base.try_clone().unwrap());
        let in_directory = passed(File::open(&directory).unwrap());
        for (files, path) in [(itself, "/dev/fd/5"), (in_directory, "/dev/fd/5/base")] {
            match files.layer(Path::new(path), PageCache::Bypassed) {
                Ok(LayerFile::Open { file, .. }) => {
                    assert_eq!(PageCache::of(&file), PageCache::Bypassed);
                    assert!(!fcntl_getfl(&file).unwrap().contains(OFlags::NONBLOCK));
                }
                Err(ImageError::DirectIo(kiln_image::AlignmentError::NotSupported)) => {}
                other => panic!("{other:?}"),
            }
        }
        // The client shares this open file.
        assert_eq!(PageCache::of(&base), PageCache::Used);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn the_access_mode_of_a_descriptor_is_respected() {
        let for_reading = File::open("/dev/null").unwrap();
        let for_writing = File::options().write(true).open("/dev/null").unwrap();
        for (file, purpose) in [(for_reading, Use::Write), (for_writing, Use::Read)] {
            let error = passed(file).reopenable(Path::new("/dev/fd/5"), purpose);
            assert_eq!(error.unwrap_err().kind(), ErrorKind::PermissionDenied);
        }
    }
}
