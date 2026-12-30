//! Directory listings.

use std::os::fd::OwnedFd;
use std::rc::Rc;

use rustix::fs::{FileType, RawDir, RawDirEntry, SeekFrom, seek};
use rustix::io::Errno;

use super::Server;
use super::arguments::Arguments;
use crate::frame::MAX_CONTENT;
use crate::fuse;

/// The buffer size for reading a directory.
const CHUNK: usize = 32 << 10;

/// The entries of an open directory.
type Entries<'chunk> = RawDir<'chunk, &'chunk OwnedFd>;

/// The requested information for each entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Detail {
    /// The name and the type.
    Name,
    /// The attributes too. This counts as a lookup of the entry.
    Attributes,
}

impl Server {
    /// `FUSE_READDIR` and `FUSE_READDIRPLUS`
    pub(super) fn read_directory(
        &mut self,
        parent: u64,
        mut arguments: Arguments<'_>,
        detail: Detail,
    ) -> Result<(), Errno> {
        let request: fuse::Transfer = arguments.take()?;
        let directory: Rc<OwnedFd> = self.handles.file(request.handle, &mut self.nodes)?;
        // The guest sends the position, so a restored server can continue.
        seek(&directory, SeekFrom::Start(request.offset))?;
        let size = usize::try_from(request.size.min(MAX_CONTENT)).map_err(|_| Errno::INVAL)?;
        let mut chunk = Vec::with_capacity(CHUNK);
        let entries = RawDir::new(&*directory, chunk.spare_capacity_mut());
        self.reply_entries(parent, detail, size, entries, RawDir::next)
    }

    /// Replies with entries of a directory, up to this size. `next` returns the next one.
    pub(super) fn reply_entries<'chunk>(
        &mut self,
        parent: u64,
        detail: Detail,
        size: usize,
        mut entries: Entries<'chunk>,
        mut next: impl for<'a> FnMut(&'a mut Entries<'chunk>) -> Option<Result<RawDirEntry<'a>, Errno>>,
    ) -> Result<(), Errno> {
        let capacity = size.min(self.reply.room());
        let mut room = capacity;
        while let Some(entry) = next(&mut entries) {
            let entry = match entry {
                Ok(entry) => entry,
                // The guest must receive the previous entries, because their lookups count. The
                // next request then returns the error.
                Err(_) if room < capacity => break,
                Err(error) => return Err(error),
            };
            let name = entry.file_name().to_bytes();
            let size = entry_size(name.len(), detail);
            if size > room {
                break;
            }
            room = room.saturating_sub(size);
            if detail == Detail::Attributes {
                let is_special = name == b"." || name == b"..";
                // Without a node, the guest looks up the entry when it needs it.
                let found = if is_special {
                    fuse::Entry::default()
                } else {
                    self.entry(parent, entry.file_name()).unwrap_or_default()
                };
                self.reply.push(&found);
            }
            self.reply.push(&fuse::DirectoryEntry {
                inode: entry.ino(),
                next: entry.next_entry_cookie(),
                name_length: u32::try_from(name.len()).map_err(|_| Errno::NAMETOOLONG)?,
                kind: number_of(entry.file_type()),
            });
            self.reply.push_bytes(name);
            let padding = name.len().next_multiple_of(8).saturating_sub(name.len());
            self.reply
                .push_bytes([0; 8].get(..padding).unwrap_or_default());
        }
        Ok(())
    }
}

/// Returns the size of an entry in a reply.
fn entry_size(name_length: usize, detail: Detail) -> usize {
    let attributes = match detail {
        Detail::Name => 0,
        Detail::Attributes => size_of::<fuse::Entry>(),
    };
    name_length
        .next_multiple_of(8)
        .saturating_add(size_of::<fuse::DirectoryEntry>())
        .saturating_add(attributes)
}

/// Returns the type of a directory entry, which consists of the upper bits of the file mode.
fn number_of(kind: FileType) -> u32 {
    match kind {
        FileType::Unknown => 0,
        kind => kind.as_raw_mode() >> 12,
    }
}
