//! Tests of listings that the host interrupts with an error.

use rustix::fs::RawDir;

use super::*;
use crate::server::directories::Detail;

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
        let mut chunk = Vec::with_capacity(1 << 10);
        let entries = RawDir::new(&directory, chunk.spare_capacity_mut());
        let mut count = 0;
        let detail = Detail::Attributes;
        let result = server.reply_entries(fuse::ROOT, detail, room, entries, |entries| {
            count += 1;
            if count > successes {
                return Some(Err(Errno::IO));
            }
            entries.next()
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
