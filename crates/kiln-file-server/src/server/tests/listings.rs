//! Tests of listings that the host interrupts with an error.

use super::*;
use crate::directory_entries::DirectoryEntries;
use crate::server::directories::Detail;

/// The entries of a directory, with an error after some of them.
struct Interrupted<'entries, E> {
    /// The entries.
    entries: &'entries mut E,
    /// The number of entries before the error.
    successes: usize,
}

impl<E: DirectoryEntries> DirectoryEntries for Interrupted<'_, E> {
    type Entry<'entries>
        = E::Entry<'entries>
    where
        Self: 'entries;

    fn next(&mut self) -> Option<Result<Self::Entry<'_>, Errno>> {
        let Some(successes) = self.successes.checked_sub(1) else {
            return Some(Err(Errno::IO));
        };
        self.successes = successes;
        self.entries.next()
    }
}

#[test]
fn an_error_of_the_host_does_not_discard_the_previous_entries() {
    let mut share = Share::new(Access::ReadWrite);
    for name in ["a", "b"] {
        fs::write(share.path(name), name).unwrap();
    }
    let directory = open(&share.directory);
    let server = &mut share.server;
    // Three entries are at least one file, besides `.` and `..`.
    for successes in [3, 0] {
        server.reply.begin(1 << 16, None);
        let room = server.reply.room();
        let result = Listings::new().read(0, &directory, 0, |entries| {
            let mut entries = Interrupted { entries, successes };
            server.reply_entries(fuse::ROOT, Detail::Attributes, room, &mut entries)
        });
        let has_entries = server.reply.room() < room;
        let expected = if successes > 0 {
            Ok(())
        } else {
            Err(Errno::IO)
        };
        assert_eq!((result, has_entries), (expected, successes > 0));
    }
}
