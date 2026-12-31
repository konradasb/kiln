//! References to files.
//!
//! macOS has no `O_PATH`: it can only open files that the user may read or write, and no sockets.
//! An open also takes about eight times as long as a request for the attributes. The server
//! therefore refers to most files by their name in an open directory. It compares the inode with
//! the known one before each use of the name, so a name that the host has given to another file is
//! detected.
//!
//! The host can also replace the file between the comparison and the use. The operation then
//! changes the new file with the same name, like one that begins a moment later. It never leaves
//! the directory, because the name has a single component and symbolic links are not followed.

use std::ffi::{CStr, CString};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::rc::Rc;

use rustix::fs::{
    AtFlags, FileType, Gid, Mode, OFlags, Stat, Timestamps, Uid, chmodat, chownat, fchmod, fchown,
    fstat, futimens, openat, readlinkat_raw, statat, utimensat,
};
use rustix::io::{Errno, fcntl_dupfd_cloexec};

use super::identity::identity;
use super::{PRIVILEGE_BITS, set_with_group};
use crate::saved::SavedIdentity;

/// The flags for each opened file. A symbolic link is not followed, and a FIFO does not block the
/// server.
const ALWAYS: OFlags = OFlags::NOFOLLOW
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY);

/// `O_SEARCH`: opens a directory only for the use of the names in it, which requires no permission
/// to list them.
const SEARCH: OFlags = OFlags::from_bits_retain(0x4010_0000);

/// The inode of a file: its device and its number.
type Inode = (i32, u64);

/// A reference to a file of any type.
#[derive(Debug)]
pub(crate) enum FileReference {
    /// An open file. All directories are open, as far as the user has the permission.
    Open(OwnedFd),
    /// A name, which is only valid as long as it belongs to this inode.
    Named {
        /// The directory.
        directory: Rc<FileReference>,
        /// The name in the directory.
        name: CString,
        /// The inode of the file.
        inode: Inode,
    },
}

impl FileReference {
    /// Returns the reference to an open file or directory.
    pub(crate) fn of_open_file(file: OwnedFd) -> Self {
        Self::Open(file)
    }

    /// Finds the file with this name in a directory. Returns its attributes too.
    pub(crate) fn find(directory: &Rc<Self>, name: &CStr) -> Result<(Self, Stat), Errno> {
        let parent = directory.as_directory()?;
        let attributes = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(attributes.st_mode) == FileType::Directory {
            match open_directory(parent, name) {
                Ok(file) => {
                    let attributes = fstat(&file)?;
                    return Ok((Self::Open(file), attributes));
                }
                Err(Errno::ACCESS | Errno::PERM) => {}
                Err(error) => return Err(error),
            }
        }
        let reference = Self::Named {
            directory: Rc::clone(directory),
            name: name.to_owned(),
            inode: inode_of(&attributes),
        };
        Ok((reference, attributes))
    }

    /// Returns whether the reference is only valid as long as the file has its name.
    pub(crate) const fn depends_on_name(&self) -> bool {
        matches!(self, Self::Named { .. })
    }

    /// Returns a reference that does not depend on the name of the file.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be opened. FIFOs, sockets and devices are never opened, because
    /// their other users would notice it.
    pub(crate) fn without_name(&self) -> Result<Self, Errno> {
        let (parent, name, inode) = match self {
            Self::Open(file) => return fcntl_dupfd_cloexec(file, 0).map(Self::Open),
            Self::Named {
                directory,
                name,
                inode,
            } => (directory.as_directory()?, name, *inode),
        };
        let kind = FileType::from_raw_mode(self.attributes()?.st_mode);
        let open = |flags| openat(parent, name, flags, Mode::empty());
        let file = match kind {
            FileType::RegularFile => match open(ALWAYS | OFlags::RDONLY) {
                // The file may be writable, but not readable.
                Err(Errno::ACCESS) => open(ALWAYS | OFlags::WRONLY)?,
                result => result?,
            },
            // This opens the link itself, and fails with `O_NOFOLLOW`.
            FileType::Symlink => open(OFlags::SYMLINK | OFlags::CLOEXEC | OFlags::NONBLOCK)?,
            _ => return Err(Errno::OPNOTSUPP),
        };
        if inode_of(&fstat(&file)?) != inode {
            return Err(Errno::STALE);
        }
        Ok(Self::Open(file))
    }

    /// Returns the descriptor for system calls with a name in this directory.
    ///
    /// # Errors
    ///
    /// Fails if this is not a directory, or if the user has no permission to open it.
    pub(crate) fn as_directory(&self) -> Result<&OwnedFd, Errno> {
        match self {
            Self::Open(file) => Ok(file),
            Self::Named { .. } => {
                let kind = FileType::from_raw_mode(self.attributes()?.st_mode);
                Err(if kind == FileType::Directory {
                    Errno::ACCESS
                } else {
                    Errno::NOTDIR
                })
            }
        }
    }

    /// Returns the descriptor that this reference uses. All names in a directory share its
    /// descriptor, and can be the only ones to use it.
    pub(crate) fn descriptor(&self) -> Option<&OwnedFd> {
        match self {
            Self::Open(file) => Some(file),
            Self::Named { directory, .. } => directory.descriptor(),
        }
    }

    /// Returns a descriptor on the same file system.
    pub(crate) fn on_file_system(&self) -> Result<BorrowedFd<'_>, Errno> {
        match self {
            Self::Open(file) => Ok(file.as_fd()),
            Self::Named { directory, .. } => directory.as_directory().map(AsFd::as_fd),
        }
    }

    /// Returns the attributes of the file.
    ///
    /// # Errors
    ///
    /// Fails with `ESTALE` if the name does not belong to the file any more.
    pub(crate) fn attributes(&self) -> Result<Stat, Errno> {
        match self {
            Self::Open(file) => fstat(file),
            Self::Named {
                directory,
                name,
                inode,
            } => {
                let found = statat(directory.as_directory()?, name, AtFlags::SYMLINK_NOFOLLOW);
                match found {
                    Ok(attributes) if inode_of(&attributes) == *inode => Ok(attributes),
                    Ok(_) | Err(Errno::NOENT) => Err(Errno::STALE),
                    Err(error) => Err(error),
                }
            }
        }
    }

    /// Returns the identity of the file in a snapshot.
    pub(crate) fn identity(&self) -> Option<SavedIdentity> {
        let attributes = self.attributes().ok()?;
        Some(identity(&attributes))
    }

    /// Reads the target of a symbolic link. Returns its length.
    pub(crate) fn read_link(&self, buffer: &mut [u8]) -> Result<usize, Errno> {
        match self.checked_name()? {
            Place::Open(file) => read_open_link(file, buffer),
            Place::Entry(directory, name) => readlinkat_raw(directory, name, buffer),
        }
    }

    /// Sets the owner and the group, as far as they are given. Like Linux, this removes the
    /// set-user-ID and the set-group-ID bit of a file, and keeps those of a directory. This system
    /// removes both.
    pub(crate) fn set_owner(&self, owner: Option<Uid>, group: Option<Gid>) -> Result<(), Errno> {
        let raw_mode = self.attributes()?.st_mode;
        let (kind, mode) = (
            FileType::from_raw_mode(raw_mode),
            Mode::from_raw_mode(raw_mode),
        );
        let has_privileges = mode.intersects(PRIVILEGE_BITS);
        if has_privileges && kind.is_file() {
            // This precedes the change, so that the new owner never gives privileges to others.
            self.set_mode(mode.difference(PRIVILEGE_BITS))?;
        }
        self.change_owner(owner, group)?;
        if has_privileges && kind.is_dir() {
            set_with_group(mode, |mode| self.set_mode(mode))?;
        }
        Ok(())
    }

    /// Sets the mode of a file or a directory.
    fn set_mode(&self, mode: Mode) -> Result<(), Errno> {
        match self.checked_name()? {
            Place::Open(file) => fchmod(file, mode),
            Place::Entry(directory, name) => {
                chmodat(directory, name, mode, AtFlags::SYMLINK_NOFOLLOW)
            }
        }
    }

    /// Sets the owner and the group with the system call.
    fn change_owner(&self, owner: Option<Uid>, group: Option<Gid>) -> Result<(), Errno> {
        match self.checked_name()? {
            Place::Open(file) => fchown(file, owner, group),
            Place::Entry(directory, name) => {
                chownat(directory, name, owner, group, AtFlags::SYMLINK_NOFOLLOW)
            }
        }
    }

    /// Sets the times.
    pub(crate) fn set_times(&self, times: &Timestamps) -> Result<(), Errno> {
        match self.checked_name()? {
            Place::Open(file) => futimens(file, times),
            Place::Entry(directory, name) => {
                utimensat(directory, name, times, AtFlags::SYMLINK_NOFOLLOW)
            }
        }
    }

    /// Returns the arguments for a system call. A name still belonged to the file during this call.
    fn checked_name(&self) -> Result<Place<'_>, Errno> {
        match self {
            Self::Open(file) => Ok(Place::Open(file)),
            Self::Named {
                directory, name, ..
            } => {
                self.attributes()?;
                Ok(Place::Entry(directory.as_directory()?, name))
            }
        }
    }
}

/// The arguments of a system call for a file.
enum Place<'reference> {
    /// The open file.
    Open(&'reference OwnedFd),
    /// A directory, and the name of the file in it.
    Entry(&'reference OwnedFd, &'reference CStr),
}

/// Opens the directory with this name. The permission to list it is not necessary.
fn open_directory(parent: &OwnedFd, name: &CStr) -> Result<OwnedFd, Errno> {
    let open = |flags| openat(parent, name, ALWAYS | flags, Mode::empty());
    match open(OFlags::RDONLY | OFlags::DIRECTORY) {
        Err(Errno::ACCESS) => open(SEARCH),
        result => result,
    }
}

/// Reads the target of an open symbolic link.
fn read_open_link(link: &OwnedFd, buffer: &mut [u8]) -> Result<usize, Errno> {
    super::system_calls::read_link(link, buffer)
}

/// Returns the inode with these attributes.
fn inode_of(attributes: &Stat) -> Inode {
    (attributes.st_dev, attributes.st_ino)
}
