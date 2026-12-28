//! Locks that prevent two VMs from writing to the same image.

use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::{Duration, Instant};
use std::{io, thread};

use crate::{ImageAccess, ImageError};

/// The maximum wait for an image that is in use.
const PATIENCE: Duration = Duration::from_millis(500);

/// The interval between two attempts.
const INTERVAL: Duration = Duration::from_millis(5);

/// What to do if another process uses a file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WhenInUse {
    /// Fail after half a second. The previous process may be about to end.
    Wait,
    /// Fail at once. A confined thread may not sleep.
    Refuse,
}

/// Claims a block device exclusively. A file lock applies to an inode, and a device can have many
/// device nodes. This claim applies to the device itself, and conflicts with a mount on the host.
pub(crate) fn claim(path: &Path) -> Result<File, ImageError> {
    let mut options = OpenOptions::new();
    let claim = options.read(true).custom_flags(libc::O_EXCL).open(path);
    claim.map_err(|error| match error.kind() {
        io::ErrorKind::ResourceBusy => ImageError::InUse,
        _ => ImageError::Open(error),
    })
}

/// Locks a file: exclusively for a writer, and shared for readers. The lock belongs to the open
/// file description, and ends when its last descriptor is closed.
///
/// # Errors
///
/// Fails if another process has a conflicting lock, or if the file system does not support locks.
pub fn lock(file: &File, access: ImageAccess) -> Result<(), ImageError> {
    let lock = match access {
        ImageAccess::ReadOnly => file.try_lock_shared(),
        ImageAccess::ReadWrite => file.try_lock(),
    };
    lock.map_err(|error| match error {
        TryLockError::WouldBlock => ImageError::InUse,
        TryLockError::Error(error) => ImageError::Lock(error),
    })
}

/// Repeats `attempt` for a short time while the file is in use by another process. The host
/// releases the files of a killed process only some time after its end, and the VM may start again
/// before that. Also, `udev` locks a block device while it probes the content, for example directly
/// after the connection.
///
/// # Errors
///
/// Fails with the last error of `attempt`.
pub fn once_free<T>(mut attempt: impl FnMut() -> Result<T, ImageError>) -> Result<T, ImageError> {
    let started = Instant::now();
    loop {
        match attempt() {
            Err(ImageError::InUse) if started.elapsed() < PATIENCE => thread::sleep(INTERVAL),
            result => return result,
        }
    }
}

/// Checks that two opens of the same path returned the same file.
///
/// # Errors
///
/// Returns the error for a path whose file was replaced between the two opens.
pub fn check_same(one: &File, other: &File) -> Result<(), ImageError> {
    let identity = |file: &File| {
        let metadata = file.metadata().map_err(ImageError::Open)?;
        Ok::<_, ImageError>((metadata.dev(), metadata.ino()))
    };
    if identity(one)? == identity(other)? {
        Ok(())
    } else {
        Err(ImageError::InUse)
    }
}
