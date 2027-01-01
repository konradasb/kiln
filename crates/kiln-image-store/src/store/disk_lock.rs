//! Locks on the disks of images.
//!
//! A running VM has a shared lock on its disk, also if it belongs to another user. A command that
//! creates a VM locks the disk before the process of the VM exists. The removal of an image needs
//! an exclusive lock.

use std::fs::{self, File, Permissions, TryLockError};
use std::io::{self, ErrorKind};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use rustix::io::Errno;

use super::locks::is_at;
use super::{ImageStore, StoredImage};
use crate::error::StoreError;

/// The maximum wait for a command that tries to remove the image.
const PATIENCE: Duration = Duration::from_millis(500);

/// The interval between two attempts.
const INTERVAL: Duration = Duration::from_millis(5);

/// A lock that keeps an image in the store until it is dropped.
#[derive(Debug)]
pub struct ImageLock {
    /// The disk.
    pub(super) disk: File,
}

impl Drop for ImageLock {
    fn drop(&mut self) {
        // A child process that starts now would keep a lock that only ends with the open file.
        // Without the lock, or on a file system without locks, this has no effect.
        let _ = self.disk.unlock();
    }
}

impl ImageStore {
    /// Prevents the removal of an image, until a VM that needs the image is recorded. Returns
    /// `None` if another command has removed the image in the meantime.
    ///
    /// On a file system without locks, the image can still be removed.
    ///
    /// # Errors
    ///
    /// Fails if the disk cannot be opened.
    pub fn lock(&self, image: &StoredImage) -> Result<Option<ImageLock>, StoreError> {
        let disk = match File::open(&image.disk) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            result => result.map_err(StoreError::about(&image.disk))?,
        };
        let started = Instant::now();
        while let Err(TryLockError::WouldBlock) = disk.try_lock_shared() {
            if started.elapsed() >= PATIENCE {
                // The process of the VM has the same problem, and reports it.
                break;
            }
            thread::sleep(INTERVAL);
        }
        Ok(is_at(&disk, &image.disk).then_some(ImageLock { disk }))
    }
}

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
