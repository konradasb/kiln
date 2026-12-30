//! Names that differ in case or Unicode normalization, and are one entry on the file system of the
//! host. The temporary directory of macOS is on such a file system.

use super::*;

/// Two names of one entry.
const PAIRS: [[&str; 2]; 2] = [["file", "FILE"], ["\u{e9}", "e\u{301}"]];

#[test]
fn both_names_are_one_file() {
    let mut share = Share::new(Access::ReadWrite);
    for [name, equal] in PAIRS {
        let (node, handle) = share.create(name, OFlags::RDWR, 0o644).unwrap();
        share.write(handle, 0, OFlags::empty(), b"content").unwrap();
        assert_eq!(share.look_up(fuse::ROOT, equal).unwrap().node, node);
        let refused = share.create(equal, OFlags::RDWR | OFlags::EXCL, 0o644);
        assert_eq!(refused, Err(Errno::EXIST));
        let (same, handle) = share.create(equal, OFlags::RDWR, 0o644).unwrap();
        assert_eq!(same, node);
        assert_eq!(share.read(handle).unwrap(), b"content");
    }
}

#[test]
fn an_open_file_remains_after_the_removal_of_the_equal_name() {
    for [name, equal] in PAIRS {
        // The current name of the node is either the removed one, or the other one.
        for last in [name, equal] {
            let mut share = Share::new(Access::ReadWrite);
            let (node, handle) = share.create(name, OFlags::RDWR, 0o644).unwrap();
            share.write(handle, 0, OFlags::empty(), b"old").unwrap();
            share.look_up(fuse::ROOT, last).unwrap();
            share.unlink(equal).unwrap();
            assert_eq!(share.read(handle).unwrap(), b"old");
            // A new file with the name is another one.
            let (new, _) = share.create(name, OFlags::RDWR, 0o644).unwrap();
            assert_ne!(new, node);
            assert_eq!(share.read(handle).unwrap(), b"old");
            share.restore();
            assert_eq!(share.read(handle), Err(Errno::STALE));
        }
    }
}

#[test]
fn a_rename_to_the_equal_name_keeps_the_file() {
    for [name, equal] in PAIRS {
        let mut share = Share::new(Access::ReadWrite);
        let (node, handle) = share.create(name, OFlags::RDWR, 0o644).unwrap();
        share.write(handle, 0, OFlags::empty(), b"content").unwrap();
        share.rename(name, fuse::ROOT, equal).unwrap();
        assert_eq!(share.look_up(fuse::ROOT, equal).unwrap().node, node);
        share.restore();
        assert_eq!(share.read(handle).unwrap(), b"content");
        share.rename(equal, fuse::ROOT, "other").unwrap();
        share.restore();
        assert_eq!(share.read(handle).unwrap(), b"content");
        assert_eq!(share.list(fuse::ROOT).len(), 3);
    }
}
