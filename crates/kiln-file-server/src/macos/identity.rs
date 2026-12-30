//! The identity of a file in a snapshot: its inode number and its creation time.
//!
//! macOS moves the creation time back if a program sets an earlier modification time. A restored
//! server then treats the file as another one, and the guest loses its open file. The opposite
//! error, access to the wrong file, would be worse.

use std::ffi::CStr;
use std::os::fd::AsFd;

use rustix::fs::{AtFlags, Stat, fstat, statat};

use crate::saved::SavedIdentity;

/// Returns the identity of a shared directory.
pub(crate) fn identity_of_directory(directory: impl AsFd) -> Option<SavedIdentity> {
    identity_of(directory)
}

/// Returns the identity of an open file.
pub(crate) fn identity_of(file: impl AsFd) -> Option<SavedIdentity> {
    fstat(file).ok().map(|attributes| identity(&attributes))
}

/// Returns the identity of the file with this name in a directory.
pub(crate) fn identity_at(directory: impl AsFd, name: &CStr) -> Option<SavedIdentity> {
    let attributes = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    Some(identity(&attributes))
}

/// Returns the identity of the file with these attributes.
pub(super) fn identity(attributes: &Stat) -> SavedIdentity {
    SavedIdentity {
        inode: attributes.st_ino,
        created_seconds: attributes.st_birthtime,
        created_nanoseconds: u32::try_from(attributes.st_birthtime_nsec).unwrap_or(0),
    }
}
