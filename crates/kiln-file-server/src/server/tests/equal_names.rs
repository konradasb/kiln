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

/// The restored server does not know yet to which file the open handle belongs.
#[test]
fn a_restored_file_is_found_by_the_equal_name() {
    type Change = fn(&mut Share, &str);
    let changes: [Change; 3] = [
        |share, equal| share.unlink(equal).unwrap(),
        |share, equal| share.rename(equal, fuse::ROOT, "other").unwrap(),
        |share, equal| share.rename("new", fuse::ROOT, equal).unwrap(),
    ];
    for [name, equal] in PAIRS {
        for change in changes {
            let mut share = Share::new(Access::ReadWrite);
            let (node, handle) = share.create(name, OFlags::RDWR, 0o644).unwrap();
            share.write(handle, 0, OFlags::empty(), b"old").unwrap();
            share.create("new", OFlags::RDWR, 0o644).unwrap();
            share.restore();
            assert_eq!(share.look_up(fuse::ROOT, equal).unwrap().node, node);
            change(&mut share, equal);
            assert_eq!(share.read(handle).unwrap(), b"old");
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

/// Each request would otherwise compare all restored nodes of the directory again.
#[test]
fn a_comparison_of_names_identifies_the_restored_nodes() {
    let mut share = Share::new(Access::ReadWrite);
    let names = ["old", "\u{e9}"];
    let nodes = names.map(|name| {
        fs::write(share.path(name), "").unwrap();
        share.look_up(fuse::ROOT, name).unwrap().node
    });
    share.restore();
    fs::write(share.path("\u{e8}"), "").unwrap();
    share.look_up(fuse::ROOT, "\u{e8}").unwrap();
    // The nodes have their files from now on, so another file with the name has another node.
    for (name, node) in names.into_iter().zip(nodes) {
        fs::rename(share.path(name), share.path("moved")).unwrap();
        fs::write(share.path(name), "").unwrap();
        assert_ne!(share.look_up(fuse::ROOT, name).unwrap().node, node);
    }
}
