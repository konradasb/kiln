//! The entries of open directories.
//!
//! A guest reads a directory in parts, and names the position of each part. The positions of APFS
//! are only valid within one open directory stream. The server therefore keeps the stream of each
//! directory that the guest reads, and gives the guest the number of the next entry instead.
//!
//! The guest often removes the entries that it has read, as `rm -r` does. The numbers of the
//! remaining entries then no longer match a stream that starts again. The server needs none in the
//! two common cases:
//!
//! - **The guest continues within the previous part**, because a program with a small buffer has
//!   not taken all of it. The server keeps the last entries.
//! - **The guest reads many directories at a time.** Before the server closes a stream, it reads
//!   some entries ahead. The guest does not know them yet, and does not remove them. A new stream
//!   continues behind the last one of them, because the other entries keep their order.
//!
//! For any other position, the server starts again and skips as many entries. So does a forked or
//! restored server, which has no streams. If entries were removed since, it skips as many of the
//! remaining ones, which the guest does not see until it reads the directory again.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::CStr;
use std::os::fd::OwnedFd;

use rustix::fs::{Dir, DirEntry, FileType};
use rustix::io::Errno;

use crate::directory_entries::{DirectoryEntries, DirectoryEntry};

/// The maximum number of streams. Each has an open file and a buffer.
pub(crate) const MAX_STREAMS: usize = 64;

/// The maximum number of directories whose entries the server remembers without a stream.
const MAX_CLOSED: usize = 512;

/// The maximum size of the last entries of a directory in memory. The kernel of a guest requests at
/// least one page, which has 16 KiB on some guests, and passes a larger part on completely.
const MAX_KEPT_SIZE: usize = 32 << 10;

/// The number of entries that the server reads before it closes a stream. The host can also remove
/// some of them.
const ENTRIES_AHEAD: usize = 16;

/// The directories that the guest reads.
#[derive(Debug, Default)]
pub(crate) struct Listings {
    /// The handle and the entries of each directory with a stream, the one that was read last at
    /// the end.
    open: VecDeque<(u64, Entries)>,
    /// The same for directories whose stream is closed.
    closed: VecDeque<(u64, ClosedEntries)>,
}

impl Listings {
    /// Returns the state without directories.
    pub(crate) const fn new() -> Self {
        Self {
            open: VecDeque::new(),
            closed: VecDeque::new(),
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
        let mut entries = if let Some(entries) = take(&mut self.open, handle) {
            entries
        } else if let Some(closed) = take(&mut self.closed, handle) {
            closed.open(directory)?
        } else {
            Entries::of(directory)?
        };
        entries.seek(position)?;
        let result = use_entries(&mut entries);
        if self.open.len() >= MAX_STREAMS
            && let Some((handle, entries)) = self.open.pop_front()
        {
            if self.closed.len() >= MAX_CLOSED {
                self.closed.pop_front();
            }
            self.closed.push_back((handle, entries.close()));
        }
        self.open.push_back((handle, entries));
        result
    }

    /// Forgets the position in a closed directory.
    pub(crate) fn close(&mut self, handle: u64) {
        drop(take(&mut self.open, handle));
        drop(take(&mut self.closed, handle));
    }
}

/// Removes the value of a directory.
fn take<T>(directories: &mut VecDeque<(u64, T)>, handle: u64) -> Option<T> {
    let index = directories.iter().position(|(other, _)| *other == handle)?;
    directories.remove(index).map(|(_, value)| value)
}

/// The last entries of a directory that the server has read. The guest has not seen all of them.
#[derive(Debug, Default)]
struct KeptEntries {
    /// The entries.
    entries: VecDeque<NumberedEntry>,
    /// The number of the entry after them.
    end: u64,
    /// The size in memory.
    size: usize,
}

impl KeptEntries {
    /// Returns the index of the entry with this number, or that of the next one after them.
    fn index_of(&self, number: u64) -> Option<usize> {
        let distance = usize::try_from(self.end.checked_sub(number)?).ok()?;
        self.entries.len().checked_sub(distance)
    }

    /// Adds the next entry of the stream. The first ones are removed above the maximum size.
    fn push(&mut self, entry: DirEntry) {
        let entry = NumberedEntry {
            entry,
            number: self.end,
        };
        self.end = self.end.saturating_add(1);
        self.size = self.size.saturating_add(entry.size());
        self.entries.push_back(entry);
        while self.size > MAX_KEPT_SIZE && self.entries.len() > 1 {
            self.remove_first();
        }
    }

    /// Removes the first entry.
    fn remove_first(&mut self) {
        if let Some(entry) = self.entries.pop_front() {
            self.size = self.size.saturating_sub(entry.size());
        }
    }
}

/// The entries of an open directory.
#[derive(Debug)]
pub(crate) struct Entries {
    /// The directory stream. It has a descriptor of its own.
    stream: Dir,
    /// The last entries of the stream.
    kept: KeptEntries,
    /// The number of the entry that [`Self::next`] returns.
    next: u64,
}

impl Entries {
    /// Returns all entries of a directory.
    fn of(directory: &OwnedFd) -> Result<Self, Errno> {
        Ok(Self {
            stream: Dir::read_from(directory)?,
            kept: KeptEntries::default(),
            next: 0,
        })
    }

    /// Continues with the entry of this number.
    fn seek(&mut self, position: u64) -> Result<(), Errno> {
        self.next = position;
        // After `rewinddir`, a program expects the current entries.
        let is_rewound = position == 0 && self.kept.end > 0;
        if let Some(index) = self.kept.index_of(position).filter(|_| !is_rewound) {
            // The guest nearly always continues, so it no longer needs the entries before.
            for _ in 0..index {
                self.kept.remove_first();
            }
            return Ok(());
        }
        if position < self.kept.end {
            self.stream.rewind();
            self.kept = KeptEntries::default();
        }
        // The directory may have fewer entries now.
        while self.kept.end < position && self.read_ahead()? {}
        Ok(())
    }

    /// Reads one entry of the stream. Returns whether there was one.
    fn read_ahead(&mut self) -> Result<bool, Errno> {
        let entry = self.stream.read().transpose()?;
        let is_present = entry.is_some();
        if let Some(entry) = entry {
            self.kept.push(entry);
        }
        Ok(is_present)
    }

    /// Closes the stream.
    fn close(mut self) -> ClosedEntries {
        for _ in 0..ENTRIES_AHEAD {
            // A new stream reports the error again.
            if !self.read_ahead().unwrap_or(false) {
                break;
            }
        }
        ClosedEntries(self.kept)
    }
}

impl DirectoryEntries for Entries {
    type Entry<'entries> = &'entries NumberedEntry;

    fn next(&mut self) -> Option<Result<&NumberedEntry, Errno>> {
        if self.next >= self.kept.end {
            match self.read_ahead() {
                Ok(true) => {}
                Ok(false) => return None,
                Err(error) => return Some(Err(error)),
            }
        }
        let index = self.kept.index_of(self.next)?;
        self.next = self.next.saturating_add(1);
        self.kept.entries.get(index).map(Ok)
    }
}

/// The entries of a directory without its stream.
#[derive(Debug)]
struct ClosedEntries(KeptEntries);

impl ClosedEntries {
    /// Opens a stream that continues after the last entry which still exists.
    fn open(self, directory: &OwnedFd) -> Result<Entries, Errno> {
        let Self(kept) = self;
        let mut stream = Dir::read_from(directory)?;
        let numbers: BTreeMap<_, _> = kept
            .entries
            .iter()
            .map(|entry| (entry.entry.file_name(), entry.number))
            .collect();
        let last = kept.entries.back().map(|entry| entry.number);
        // The number of the last entry that was found, and the number of entries up to it.
        let mut found = None;
        let mut count = 0_u64;
        while found.is_none_or(|(number, _)| Some(number) != last)
            && let Some(entry) = stream.read().transpose()?
        {
            count = count.saturating_add(1);
            if let Some(number) = numbers.get(entry.file_name()) {
                found = found.max(Some((*number, count)));
            }
        }
        if found.is_none_or(|(number, _)| Some(number) != last) {
            stream.rewind();
            // Without a known entry, only the number remains.
            let skipped = found.map_or(kept.end, |(_, count)| count);
            for _ in 0..skipped {
                if stream.read().transpose()?.is_none() {
                    break;
                }
            }
        }
        Ok(Entries {
            stream,
            next: kept.end,
            kept,
        })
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

impl NumberedEntry {
    /// Returns the size in memory.
    fn size(&self) -> usize {
        let name = self.entry.file_name().count_bytes();
        size_of::<Self>().saturating_add(name)
    }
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
            assert_eq!(listings.open.len(), MAX_STREAMS);
        }
        handles.for_each(|handle| listings.close(handle));
        assert!(listings.open.is_empty() && listings.closed.is_empty());
    }

    /// Reads all entries from a position on, and removes each file after its part. The guest takes
    /// only `count` entries of each part.
    fn remove_all(files: &TestDirectory, count: usize, between: impl Fn(&mut Listings)) {
        let directory = OwnedFd::from(File::open(&**files).unwrap());
        let mut listings = Listings::new();
        let mut position = 0;
        loop {
            let mut part = names(&mut listings, 1, &directory, position, 30);
            part.truncate(count);
            if part.is_empty() {
                break;
            }
            position += u64::try_from(part.len()).unwrap();
            for name in part.iter().filter(|name| !name.starts_with('.')) {
                fs::remove_file(files.join(name)).unwrap();
            }
            between(&mut listings);
        }
        assert_eq!(fs::read_dir(&**files).unwrap().count(), 0);
    }

    #[test]
    fn a_guest_can_remove_the_entries_that_it_has_read() {
        for count in [30, 29, 7] {
            remove_all(&directory().0, count, |_| {});
        }
    }

    #[test]
    fn a_closed_stream_continues_after_a_removal() {
        let (_others, other) = directory();
        for count in [30, 7] {
            remove_all(&directory().0, count, |listings| {
                for handle in 2..100 {
                    names(listings, handle, &other, 0, 1);
                }
                assert!(listings.closed.iter().any(|(handle, _)| *handle == 1));
            });
        }
    }

    #[test]
    fn the_host_can_remove_the_next_entries() {
        // The closed stream ends after entry 25. The server knows the entries before.
        for removed in [25..26, 26..27, 20..40, 10..100] {
            let (files, directory) = directory();
            let (_others, other) = self::directory();
            let mut listings = Listings::new();
            let all = names(&mut listings, 1, &directory, 0, usize::MAX);
            names(&mut listings, 2, &directory, 0, 10);
            for handle in 3..100 {
                names(&mut listings, handle, &other, 0, 1);
            }
            for name in all[removed.clone()]
                .iter()
                .filter(|name| !name.starts_with('.'))
            {
                fs::remove_file(files.join(name)).unwrap();
            }
            let found = names(&mut listings, 2, &directory, 10, usize::MAX);
            let expected = all.iter().enumerate().skip(10);
            // Removed entries that the server has read remain in the listing.
            let expected = expected.filter(|(index, _)| *index < 26 || !removed.contains(index));
            let expected: Vec<_> = expected.map(|(_, name)| name.clone()).collect();
            assert_eq!(found, expected, "{removed:?}");
        }
    }

    #[test]
    fn a_rewound_directory_has_its_current_entries() {
        let files = TestDirectory::new("listings");
        fs::write(files.join("old"), "").unwrap();
        fs::write(files.join("older"), "").unwrap();
        let directory = OwnedFd::from(File::open(&*files).unwrap());
        let mut listings = Listings::new();
        // The program does not read on until the end.
        assert_eq!(names(&mut listings, 1, &directory, 0, usize::MAX).len(), 4);
        fs::remove_file(files.join("old")).unwrap();
        fs::write(files.join("new"), "").unwrap();
        let mut found = names(&mut listings, 1, &directory, 0, usize::MAX);
        found.sort();
        assert_eq!(found, [".", "..", "new", "older"]);
    }

    #[test]
    fn the_kept_entries_have_a_maximum_size() {
        let files = TestDirectory::new("listings");
        for number in 0..500 {
            fs::write(files.join(format!("{number:0200}")), "").unwrap();
        }
        let directory = OwnedFd::from(File::open(&*files).unwrap());
        let mut listings = Listings::new();
        let all = names(&mut listings, 1, &directory, 0, usize::MAX);
        assert_eq!(all.len(), 502);
        let (_, entries) = &listings.open[0];
        assert!(entries.kept.size <= MAX_KEPT_SIZE);
        assert!(entries.kept.entries.len() > 100);
        assert_eq!(names(&mut listings, 1, &directory, 1, 3), all[1..4]);
    }
}
