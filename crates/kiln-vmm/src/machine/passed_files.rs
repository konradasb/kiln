//! Passed file descriptors, which a spec refers to with paths such as `/dev/fd/5`.
//!
//! Most resources need only one descriptor, so the machine duplicates the passed one. This also
//! works for sockets, for tap devices, and for files that this process has no permission to open.
//!
//! Disks and overlays are opened twice, so they are opened again through `/proc/self/fd`. The new
//! open file description also has its own lock, offset and flags, which the sender of the
//! descriptor does not share.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::Path;

use kiln_spec::descriptor_in;
use rustix::fs::{OFlags, fcntl_getfl};

/// The passed file descriptors, by the numbers in the spec. The numbers are only names, and can
/// differ from the actual numbers in this process.
#[derive(Debug, Default)]
pub struct PassedFiles(BTreeMap<u32, OwnedFd>);

/// The required access to a file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Use {
    /// Reading a file, or looking up files in a directory.
    Read,
    /// Reading and writing.
    Write,
}

impl PassedFiles {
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
    /// Fails if the descriptor was not passed, or if its access mode does not allow this use. The
    /// check is necessary because this process may have more permissions than the caller intended
    /// to grant with the descriptor.
    pub(super) fn reopenable<'path>(
        &self,
        path: &'path Path,
        purpose: Use,
    ) -> io::Result<Cow<'path, Path>> {
        let Some(file) = self.find(path)? else {
            return Ok(Cow::Borrowed(path));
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
        let number = file.as_raw_fd();
        Ok(Cow::Owned(format!("/proc/self/fd/{number}").into()))
    }

    /// Returns the descriptor that `path` refers to, or `None` for an ordinary path.
    fn find(&self, path: &Path) -> io::Result<Option<BorrowedFd<'_>>> {
        let Some(number) = descriptor_in(path) else {
            return Ok(None);
        };
        let file = self.0.get(&number).ok_or_else(|| {
            let detail = format!("file descriptor {number} was not passed");
            io::Error::new(ErrorKind::NotFound, detail)
        })?;
        Ok(Some(file.as_fd()))
    }
}

impl FromIterator<(u32, OwnedFd)> for PassedFiles {
    fn from_iter<I: IntoIterator<Item = (u32, OwnedFd)>>(files: I) -> Self {
        Self(files.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Read;

    use super::*;

    /// Passes a file as number 5.
    fn passed(file: File) -> PassedFiles {
        [(5, file.into())].into_iter().collect()
    }

    #[test]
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
    fn the_access_mode_of_a_descriptor_is_respected() {
        let for_reading = File::open("/dev/null").unwrap();
        let for_writing = File::options().write(true).open("/dev/null").unwrap();
        for (file, purpose) in [(for_reading, Use::Write), (for_writing, Use::Read)] {
            let error = passed(file).reopenable(Path::new("/dev/fd/5"), purpose);
            assert_eq!(error.unwrap_err().kind(), ErrorKind::PermissionDenied);
        }
    }
}
