//! Tests of open files with several names in a snapshot.

use super::*;

/// Returns a share with the open file `a`, its node and its handle.
fn share_with_file() -> (Share, u64, u64) {
    let mut share = Share::new(Access::ReadWrite);
    let (node, handle) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    share.write(handle, 0, OFlags::empty(), b"content").unwrap();
    (share, node, handle)
}

#[test]
fn an_open_file_keeps_its_first_name_after_the_removal_of_the_second() {
    let (mut share, node, handle) = share_with_file();
    share.link(node, "b").unwrap();
    share.unlink("b").unwrap();
    share.restore();
    assert_eq!(share.read(handle).unwrap(), b"content");
    assert_eq!(share.look_up(fuse::ROOT, "a").unwrap().node, node);
}

#[test]
fn an_open_file_keeps_its_other_name_after_a_rename() {
    // The rename changes the last name or the first one, and the removal then concerns the other.
    for (renamed, removed) in [("b", "c"), ("a", "b")] {
        let (mut share, node, handle) = share_with_file();
        share.link(node, "b").unwrap();
        share.rename(renamed, fuse::ROOT, "c").unwrap();
        share.unlink(removed).unwrap();
        share.restore();
        assert_eq!(share.read(handle).unwrap(), b"content", "{renamed}");
    }
}

#[test]
fn a_name_that_the_host_has_given_to_another_file_is_not_used() {
    let (mut share, node, handle) = share_with_file();
    share.link(node, "b").unwrap();
    fs::write(share.path("new"), "other").unwrap();
    fs::rename(share.path("new"), share.path("a")).unwrap();
    share.unlink("b").unwrap();
    // The open descriptor still refers to the file.
    assert_eq!(share.read(handle).unwrap(), b"content");
    share.restore();
    assert_eq!(share.read(handle), Err(Errno::STALE));
}

#[test]
fn an_open_file_keeps_its_first_name_after_the_host_has_removed_the_second() {
    let (mut share, node, handle) = share_with_file();
    fs::create_dir(share.path("directory")).unwrap();
    let directory = share.look_up(fuse::ROOT, "directory").unwrap().node;
    share.rename("a", directory, "a").unwrap();
    share.link(node, "b").unwrap();
    fs::remove_file(share.path("b")).unwrap();
    share.restore();
    assert_eq!(share.read(handle).unwrap(), b"content");
    assert_eq!(share.look_up(directory, "a").unwrap().node, node);
    // The host has removed both names.
    fs::remove_file(share.path("directory/a")).unwrap();
    share.restore();
    assert_eq!(share.read(handle), Err(Errno::STALE));
}
