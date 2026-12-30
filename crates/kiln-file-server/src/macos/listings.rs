//! The entries of open directories.
//!
//! A guest reads a directory in parts, and names the position of each part. The positions of APFS
//! are only valid within one open directory stream. The server therefore keeps the stream of each
//! directory that the guest reads, and gives the guest the number of the next entry instead. The
//! guest nearly always continues where the previous part ended. For another position, the server
//! starts again and skips the entries before it.
//!
//! A forked or restored server has no streams. If entries were removed since, it skips as many of
//! the remaining ones, which the guest does not see until it reads the directory again.

use std::ffi::CStr;
use std::os::fd::OwnedFd;

use rustix::fs::{Dir, DirEntry, FileType};
use rustix::io::Errno;

use crate::directory_entries::{DirectoryEntries, DirectoryEntry};

/// The maximum number of streams. Each has an open file and a buffer. A guest can read more
/// directories at a time, but the server then starts some of them again.
pub(crate) const MAX_STREAMS: usize = 64;

/// The streams of the directories that the guest reads.
#[derive(Debug, Default)]
pub(crate) struct Listings {
    /// The handle and the stream of each directory, the one that was read last at the end.
    streams: Vec<(u64, Entries)>,
}

impl Listings {
    /// Returns the state without streams.
    pub(crate) const fn new() -> Self {
        Self {
            streams: Vec::new(),
        }
    }

    /// Calls `use_entries` with the entries of an open directory from this position on.
    pub(crate) fn read<T>(
        &mut self,
        handle: u64,
        directory: &OwnedFd,
        position: u64,
        use_entries: impl FnOnce(&mut Entries) -> Result<T, Errno>,
    ) -> Result<T, Errno> {
        let mut entries = match self.take(handle) {
            Some(entries) => entries,
            None => Entries::of(directory)?,
        };
        entries.seek(position)?;
        let result = use_entries(&mut entries);
        if self.streams.len() >= MAX_STREAMS {
            self.streams.remove(0);
        }
        self.streams.push((handle, entries));
        result
    }

    /// Forgets the position in a closed directory.
    pub(crate) fn close(&mut self, handle: u64) {
        drop(self.take(handle));
    }

    /// Removes the stream of a directory.
    fn take(&mut self, handle: u64) -> Option<Entries> {
        let mut streams = self.streams.iter();
        let index = streams.position(|(other, _)| *other == handle)?;
        Some(self.streams.remove(index).1)
    }
}

/// The entries of an open directory.
#[derive(Debug)]
pub(crate) struct Entries {
    /// The directory stream. It has a descriptor of its own.
    stream: Dir,
    /// The number of the entry that the stream returns next.
    next: u64,
    /// The last returned entry. The reply to the guest may have had no room for it.
    last: Option<NumberedEntry>,
    /// Whether [`Self::next`] returns the last entry again.
    repeats_last: bool,
}

impl Entries {
    /// Returns all entries of a directory.
    fn of(directory: &OwnedFd) -> Result<Self, Errno> {
        Ok(Self {
            stream: Dir::read_from(directory)?,
            next: 0,
            last: None,
            repeats_last: false,
        })
    }

    /// Continues with the entry of this number.
    fn seek(&mut self, position: u64) -> Result<(), Errno> {
        self.repeats_last = false;
        if position == self.next {
            return Ok(());
        }
        if self
            .last
            .as_ref()
            .is_some_and(|last| last.number == position)
        {
            self.repeats_last = true;
            return Ok(());
        }
        if position < self.next {
            self.stream.rewind();
            self.next = 0;
            self.last = None;
        }
        while self.next < position {
            // The directory may have fewer entries now.
            let Some(entry) = self.stream.read() else {
                break;
            };
            entry?;
            self.next = self.next.saturating_add(1);
        }
        Ok(())
    }
}

impl DirectoryEntries for Entries {
    type Entry<'entries> = &'entries NumberedEntry;

    fn next(&mut self) -> Option<Result<&NumberedEntry, Errno>> {
        if self.repeats_last {
            self.repeats_last = false;
            return self.last.as_ref().map(Ok);
        }
        let entry = match self.stream.read()? {
            Ok(entry) => entry,
            Err(error) => return Some(Err(error)),
        };
        let number = self.next;
        self.next = number.saturating_add(1);
        Some(Ok(self.last.insert(NumberedEntry { entry, number })))
    }
}

/// An entry of a directory, and its position.
#[derive(Debug)]
pub(crate) struct NumberedEntry {
    /// The entry.
    entry: DirEntry,
    /// The number of entries before it.
    number: u64,
}

impl DirectoryEntry for &NumberedEntry {
    fn name(&self) -> &CStr {
        self.entry.file_name()
    }

    fn inode(&self) -> u64 {
        self.entry.ino()
    }

    fn kind(&self) -> FileType {
        self.entry.file_type()
    }

    fn next_position(&self) -> u64 {
        self.number.saturating_add(1)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs::{self, File};

    use kiln_test_files::TestDirectory;

    use super::*;

    /// Returns the names of up to `count` entries from a position on.
    fn names(
        listings: &mut Listings,
        handle: u64,
        directory: &OwnedFd,
        position: u64,
        count: usize,
    ) -> Vec<String> {
        let read = |entries: &mut Entries| {
            let mut names = Vec::new();
            let mut next = position;
            while names.len() < count
                && let Some(entry) = entries.next()
            {
                let entry = entry?;
                next += 1;
                assert_eq!(entry.next_position(), next);
                names.push(entry.name().to_str().unwrap().to_owned());
            }
            Ok(names)
        };
        listings.read(handle, directory, position, read).unwrap()
    }

    /// Returns a directory with 100 files.
    fn directory() -> (TestDirectory, OwnedFd) {
        let directory = TestDirectory::new("listings");
        for number in 0..100 {
            fs::write(directory.join(number.to_string()), "").unwrap();
        }
        let open = File::open(&*directory).unwrap();
        (directory, open.into())
    }

    #[test]
    fn every_position_can_be_read_again() {
        let (_files, directory) = directory();
        let mut listings = Listings::new();
        let all = names(&mut listings, 1, &directory, 0, usize::MAX);
        assert_eq!(all.len(), 102);
        assert_eq!(all.iter().collect::<BTreeSet<_>>().len(), 102);
        // Forwards, backwards, the last entry again, and after the end.
        for position in [0, 10, 20, 19, 5, 101, 100, 102, 200, 50] {
            let start = usize::try_from(position).unwrap().min(all.len());
            let expected = &all[start..all.len().min(start + 10)];
            let found = names(&mut listings, 1, &directory, position, 10);
            assert_eq!(found, expected, "{position}");
        }
    }

    #[test]
    fn many_directories_are_read_at_a_time() {
        let (_files, directory) = directory();
        let mut listings = Listings::new();
        let all = names(&mut listings, 1, &directory, 0, usize::MAX);
        let handles = 0..100;
        for position in [0, 10] {
            for handle in handles.clone() {
                let start = usize::try_from(position).unwrap();
                let found = names(&mut listings, handle, &directory, position, 10);
                assert_eq!(found, all[start..start + 10]);
            }
            assert_eq!(listings.streams.len(), MAX_STREAMS);
        }
        handles.for_each(|handle| listings.close(handle));
        assert_eq!(listings.streams.len(), 0);
    }
}
