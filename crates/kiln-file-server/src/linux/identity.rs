//! The identity of a file in a snapshot.
//!
//! The device numbers of a host can change with a restart, and a file system can reuse the inode
//! number of a removed file. A saved file is therefore identified by its inode number and its
//! creation time. A file system without creation times has no such identities.
//!
//! An overlay file system has none either. It copies a file to its upper layer before the first
//! change, and the copy has a new creation time, although it is still the same file to programs.

use std::ffi::CStr;
use std::os::fd::AsFd;

use rustix::fs::{AtFlags, StatxFlags, fstatfs, statx};

use crate::saved::SavedIdentity;

/// The type of an overlay file system in `statfs`.
const OVERLAY: i64 = 0x794c_7630;

/// Returns the identity of a shared directory. Without it, the identities of its files are not used
/// after a restore.
pub(crate) fn identity_of_directory(directory: impl AsFd) -> Option<SavedIdentity> {
    let kind = fstatfs(&directory).ok()?.f_type;
    (kind != OVERLAY).then(|| identity_of(directory)).flatten()
}

/// Returns the identity of an open file.
pub(crate) fn identity_of(file: impl AsFd) -> Option<SavedIdentity> {
    identity_at(file, c"")
}

/// Returns the identity of the file with this name in a directory. An empty name is the directory
/// itself.
pub(crate) fn identity_at(directory: impl AsFd, name: &CStr) -> Option<SavedIdentity> {
    let flags = AtFlags::EMPTY_PATH | AtFlags::SYMLINK_NOFOLLOW;
    let wanted = StatxFlags::INO | StatxFlags::BTIME;
    let found = statx(directory, name, flags, wanted).ok()?;
    StatxFlags::from_bits_retain(found.stx_mask)
        .contains(wanted)
        .then_some(SavedIdentity {
            inode: found.stx_ino,
            created_seconds: found.stx_btime.tv_sec,
            created_nanoseconds: found.stx_btime.tv_nsec,
        })
}
