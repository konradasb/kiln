//! The entries of open directories. Linux gives each entry a position that remains valid as long as
//! the directory exists, so the server stores nothing.

use std::ffi::CStr;
use std::os::fd::OwnedFd;

use rustix::fs::{FileType, RawDir, RawDirEntry, SeekFrom, seek};
use rustix::io::Errno;

use crate::directory_entries::{DirectoryEntries, DirectoryEntry};

/// The buffer size for reading a directory.
const CHUNK: usize = 32 << 10;

/// The positions in open directories, which exist only on other systems.
#[derive(Debug, Default)]
pub(crate) struct Listings;

impl Listings {
    /// Returns the initial state.
    pub(crate) const fn new() -> Self {
        Self
    }

    /// Calls `use_entries` with the entries of an open directory from this position on.
    #[expect(clippy::unused_self, reason = "macOS needs the state")]
    pub(crate) fn read<T>(
        &mut self,
        _handle: u64,
        directory: &OwnedFd,
        position: u64,
        use_entries: impl FnOnce(&mut Entries<'_>) -> Result<T, Errno>,
    ) -> Result<T, Errno> {
        seek(directory, SeekFrom::Start(position))?;
        let mut chunk = Vec::with_capacity(CHUNK);
        use_entries(&mut Entries(RawDir::new(
            directory,
            chunk.spare_capacity_mut(),
        )))
    }

    /// Forgets the position in a closed directory.
    #[expect(clippy::unused_self, reason = "macOS needs the state")]
    pub(crate) fn close(&mut self, _handle: u64) {}
}

/// The entries of an open directory.
pub(crate) struct Entries<'chunk>(RawDir<'chunk, &'chunk OwnedFd>);

impl DirectoryEntries for Entries<'_> {
    type Entry<'entries>
        = RawDirEntry<'entries>
    where
        Self: 'entries;

    fn next(&mut self) -> Option<Result<RawDirEntry<'_>, Errno>> {
        self.0.next()
    }
}

impl DirectoryEntry for RawDirEntry<'_> {
    fn name(&self) -> &CStr {
        self.file_name()
    }

    fn inode(&self) -> u64 {
        self.ino()
    }

    fn kind(&self) -> FileType {
        self.file_type()
    }

    fn next_position(&self) -> u64 {
        self.next_entry_cookie()
    }
}
