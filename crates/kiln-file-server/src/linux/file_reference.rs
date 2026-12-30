//! References to files: `O_PATH` descriptors.

use std::ffi::CStr;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::rc::Rc;

use rustix::fs::{
    AtFlags, Gid, Mode, OFlags, Stat, Timestamps, Uid, chownat, fstat, openat, readlinkat_raw,
    utimensat,
};
use rustix::io::Errno;

use super::identity::identity_of;
use crate::saved::SavedIdentity;

/// The flags for an `O_PATH` descriptor. Symbolic links are not followed.
const FLAGS: OFlags = OFlags::PATH
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY);

/// A reference to a file of any type, which gives no access to its content. It is an `O_PATH`
/// descriptor, except for the shared directory. The file keeps its identity if it is renamed or
/// removed.
#[derive(Debug)]
pub(crate) struct FileReference(OwnedFd);

impl FileReference {
    /// Returns the reference to an open directory.
    pub(crate) fn of_directory(directory: OwnedFd) -> Self {
        Self(directory)
    }

    /// Finds the file with this name in a directory. Returns its attributes too.
    pub(crate) fn find(directory: &Rc<Self>, name: &CStr) -> Result<(Self, Stat), Errno> {
        let file = openat(&directory.0, name, FLAGS, Mode::empty())?;
        let attributes = fstat(&file)?;
        Ok((Self(file), attributes))
    }

    /// Returns whether the reference is only valid as long as the file has its name.
    #[expect(
        clippy::unused_self,
        reason = "the result depends on the file on macOS"
    )]
    pub(crate) const fn depends_on_name(&self) -> bool {
        false
    }

    /// Returns a reference that does not depend on the name of the file.
    pub(crate) fn without_name(&self) -> Result<Self, Errno> {
        self.0.try_clone().map(Self).map_err(|_| Errno::MFILE)
    }

    /// Returns the descriptor for system calls with a name in this directory.
    pub(crate) fn as_directory(&self) -> Result<&OwnedFd, Errno> {
        Ok(&self.0)
    }

    /// Returns the descriptors that this reference uses.
    pub(crate) fn descriptor(&self) -> Option<&OwnedFd> {
        Some(&self.0)
    }

    /// Returns a descriptor on the same file system.
    pub(crate) fn on_file_system(&self) -> Result<BorrowedFd<'_>, Errno> {
        Ok(self.0.as_fd())
    }

    /// Returns the attributes of the file.
    pub(crate) fn attributes(&self) -> Result<Stat, Errno> {
        fstat(&self.0)
    }

    /// Returns the identity of the file in a snapshot.
    pub(crate) fn identity(&self) -> Option<SavedIdentity> {
        identity_of(&self.0)
    }

    /// Reads the target of a symbolic link. Returns its length.
    pub(crate) fn read_link(&self, buffer: &mut [u8]) -> Result<usize, Errno> {
        readlinkat_raw(&self.0, c"", buffer)
    }

    /// Sets the owner and the group, as far as they are given.
    pub(crate) fn set_owner(&self, owner: Option<Uid>, group: Option<Gid>) -> Result<(), Errno> {
        chownat(&self.0, c"", owner, group, AtFlags::EMPTY_PATH)
    }

    /// Sets the times.
    pub(crate) fn set_times(&self, times: &Timestamps) -> Result<(), Errno> {
        utimensat(&self.0, c"", times, AtFlags::EMPTY_PATH)
    }
}
