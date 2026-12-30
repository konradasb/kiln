//! Directory listings.

use std::mem;

use rustix::fs::FileType;
use rustix::io::Errno;

use super::Server;
use super::arguments::Arguments;
use crate::directory_entries::{DirectoryEntries, DirectoryEntry};
use crate::frame::MAX_CONTENT;
use crate::{fuse, system};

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
        let directory = self.handles.file(request.handle, &mut self.nodes)?;
        let size = usize::try_from(request.size.min(MAX_CONTENT)).map_err(|_| Errno::INVAL)?;
        let mut listings = mem::take(&mut self.listings);
        // The guest sends the position, so a restored server can continue.
        let result = listings.read(request.handle, &directory, request.offset, |entries| {
            self.reply_entries(parent, detail, size, entries)
        });
        self.listings = listings;
        result
    }

    /// Replies with entries of a directory, up to this size.
    pub(super) fn reply_entries(
        &mut self,
        parent: u64,
        detail: Detail,
        size: usize,
        entries: &mut impl DirectoryEntries,
    ) -> Result<(), Errno> {
        let capacity = size.min(self.reply.room());
        let mut room = capacity;
        while let Some(entry) = entries.next() {
            let entry = match entry {
                Ok(entry) => entry,
                // The guest must receive the previous entries, because their lookups count. The
                // next request then returns the error.
                Err(_) if room < capacity => break,
                Err(error) => return Err(error),
            };
            let name = entry.name().to_bytes();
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
                    self.entry(parent, entry.name()).unwrap_or_default()
                };
                self.reply.push(&found);
            }
            self.reply.push(&fuse::DirectoryEntry {
                inode: entry.inode(),
                next: entry.next_position(),
                name_length: u32::try_from(name.len()).map_err(|_| Errno::NAMETOOLONG)?,
                kind: number_of(entry.kind()),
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
        kind => system::mode_for_guest(kind.as_raw_mode()) >> 12,
    }
}
