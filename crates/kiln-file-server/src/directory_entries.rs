//! The entries of a directory, as every system provides them.

use std::ffi::CStr;

use rustix::fs::FileType;
use rustix::io::Errno;

/// An entry of a directory.
pub(crate) trait DirectoryEntry {
    /// Returns the name.
    fn name(&self) -> &CStr;

    /// Returns the inode number.
    fn inode(&self) -> u64;

    /// Returns the type.
    fn kind(&self) -> FileType;

    /// Returns the position of the next entry.
    fn next_position(&self) -> u64;
}

/// The remaining entries of an open directory.
pub(crate) trait DirectoryEntries {
    /// An entry, which can refer to the buffer of the entries.
    type Entry<'entries>: DirectoryEntry
    where
        Self: 'entries;

    /// Returns the next entry, or `None` after the last one.
    fn next(&mut self) -> Option<Result<Self::Entry<'_>, Errno>>;
}
