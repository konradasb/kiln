//! Locks on the disks of images.
//!
//! A running VM has a shared lock on its disk, also if it belongs to another user. The removal of
//! an image needs an exclusive lock.

use std::fs::{self, File, Permissions, TryLockError};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use rustix::io::Errno;

/// Locks a disk as its only user. Returns nothing if a VM has opened it.
pub(super) fn claim(path: &Path) -> io::Result<Option<File>> {
    let mut file = open_for_lock(path)?;
    let mut locked = file.try_lock();
    if let Err(TryLockError::Error(error)) = &locked
        && error.raw_os_error() == Some(Errno::BADF.raw_os_error())
    {
        // The user of the disk could be on another host.
        file = open_read_only_file_for_writing(path)?;
        locked = file.try_lock();
    }
    match locked {
        Err(TryLockError::WouldBlock) => Ok(None),
        // Not every network file system supports the lock.
        Ok(()) | Err(TryLockError::Error(_)) => Ok(Some(file)),
    }
}

/// Opens a file for a check of its lock. NFS refuses an exclusive lock through a file that is open
/// only for reading. Disks are read-only, so only root can open them for writing.
pub(super) fn open_for_lock(path: &Path) -> io::Result<File> {
    let file = File::options().read(true).write(true).open(path);
    file.or_else(|_| File::open(path))
}

/// Opens a file for writing that not even its owner may write. The file is read-only again
/// afterwards.
pub(super) fn open_read_only_file_for_writing(path: &Path) -> io::Result<File> {
    let permissions = fs::metadata(path)?.permissions();
    fs::set_permissions(path, Permissions::from_mode(0o600))?;
    let file = File::options().read(true).write(true).open(path);
    fs::set_permissions(path, permissions)?;
    file
}
