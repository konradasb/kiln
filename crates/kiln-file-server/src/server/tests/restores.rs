//! Changes of names after a restore, before the server has opened the files again.

use super::*;

/// Returns a share with an open file of this name and content, after a restore. Also returns the
/// node and the handle of the file.
fn restored_with(name: &str, content: &[u8]) -> (Share, u64, u64) {
    let mut share = Share::new(Access::ReadWrite);
    let (node, handle) = share.create(name, OFlags::RDWR, 0o644).unwrap();
    share.write(handle, 0, OFlags::empty(), content).unwrap();
    share.restore();
    (share, node, handle)
}

/// The guest keeps its open files if the server exits, and still has them after a restore.
#[test]
fn files_of_a_lost_server_are_not_mixed_up_with_later_ones() {
    let mut share = Share::new(Access::ReadWrite);
    let (old, log) = share.create("log", OFlags::RDWR, 0o644).unwrap();
    share.restore_from(&SavedFiles::of_lost_server(0));
    let (node, handle) = share.create("settings", OFlags::RDWR, 0o644).unwrap();
    assert!(node != old && handle != log);
    let written = share.write(log, 0, OFlags::empty(), b"message");
    assert_eq!(written.unwrap_err(), Errno::BADF);
    assert_eq!(fs::read(share.path("settings")).unwrap(), b"");
}

#[test]
fn a_rename_applies_to_open_files() {
    let (mut share, node, log) = restored_with("log", b"old");
    share.rename("log", fuse::ROOT, "log.1").unwrap();
    let (new, _) = share.create("log", OFlags::RDWR, 0o644).unwrap();
    assert_ne!(new, node);
    share.write(log, 0, OFlags::empty(), b"new").unwrap();
    assert_eq!(fs::read(share.path("log.1")).unwrap(), b"new");
    assert_eq!(fs::read(share.path("log")).unwrap(), b"");
    assert_eq!(share.look_up(fuse::ROOT, "log.1").unwrap().node, node);
}

#[test]
fn an_exchange_of_names_applies_to_open_files() {
    let mut share = Share::new(Access::ReadWrite);
    let (_, one) = share.create("one", OFlags::RDWR, 0o644).unwrap();
    let (_, other) = share.create("other", OFlags::RDWR, 0o644).unwrap();
    share.write(one, 0, OFlags::empty(), b"1").unwrap();
    share.restore();
    share.rename_with("one", "other", EXCHANGE).unwrap();
    assert_eq!(share.read(one).unwrap(), b"1");
    assert_eq!(share.read(other).unwrap(), b"");
}

#[test]
fn a_renamed_directory_keeps_its_open_files() {
    let mut share = Share::new(Access::ReadWrite);
    fs::create_dir(share.path("before")).unwrap();
    let directory = share.look_up(fuse::ROOT, "before").unwrap().node;
    let (_, handle) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    share.write(handle, 0, OFlags::empty(), b"content").unwrap();
    share.rename("a", directory, "a").unwrap();
    share.restore();
    share.rename("before", fuse::ROOT, "after").unwrap();
    fs::create_dir(share.path("before")).unwrap();
    fs::write(share.path("before/a"), "other").unwrap();
    assert_eq!(share.read(handle).unwrap(), b"content");
}

#[test]
fn removed_files_remain_open() {
    let (mut share, _, handle) = restored_with("temporary", b"content");
    share.unlink("temporary").unwrap();
    assert_eq!(share.read(handle).unwrap(), b"content");
    share.create("temporary", OFlags::RDWR, 0o644).unwrap();
    assert_eq!(share.read(handle).unwrap(), b"content");
}

#[test]
fn replaced_files_remain_open() {
    let (mut share, node, handle) = restored_with("library", b"old");
    let (_, new) = share.create("library.new", OFlags::RDWR, 0o644).unwrap();
    share.write(new, 0, OFlags::empty(), b"new").unwrap();
    share.rename("library.new", fuse::ROOT, "library").unwrap();
    assert_eq!(share.read(handle).unwrap(), b"old");
    assert_eq!(share.read(new).unwrap(), b"new");
    assert_ne!(share.look_up(fuse::ROOT, "library").unwrap().node, node);
}

#[test]
fn a_lookup_finds_the_restored_node() {
    let (mut share, node, _) = restored_with("a", b"");
    assert_eq!(share.look_up(fuse::ROOT, "a").unwrap().node, node);
}

#[test]
fn a_new_file_does_not_replace_a_lost_one() {
    let (mut share, node, handle) = restored_with("a", b"lost");
    fs::remove_file(share.path("a")).unwrap();
    let (new, _) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    assert_ne!(new, node);
    assert_eq!(share.read(handle), Err(Errno::STALE));

    let (mut share, _, handle) = restored_with("a", b"lost");
    fs::remove_file(share.path("a")).unwrap();
    share.create("b", OFlags::RDWR, 0o644).unwrap();
    share.rename("b", fuse::ROOT, "a").unwrap();
    assert_eq!(share.read(handle), Err(Errno::STALE));

    // The host has replaced the file by a directory, which the guest removes.
    let (mut share, _, handle) = restored_with("a", b"lost");
    fs::remove_file(share.path("a")).unwrap();
    fs::create_dir(share.path("a")).unwrap();
    share
        .send(Operation::RemoveDirectory, fuse::ROOT, &[&text("a")])
        .unwrap();
    share.create("a", OFlags::RDWR, 0o644).unwrap();
    assert_eq!(share.read(handle), Err(Errno::STALE));
}

#[test]
fn a_hard_link_does_not_hide_a_restored_node() {
    let (mut share, node, handle) = restored_with("one", b"content");
    fs::hard_link(share.path("one"), share.path("other")).unwrap();
    // The server cannot know yet that the restored node is the same file.
    let other = share.look_up(fuse::ROOT, "other").unwrap().node;
    assert_ne!(other, node);
    share.rename("one", fuse::ROOT, "moved").unwrap();
    share.create("one", OFlags::RDWR, 0o644).unwrap();
    assert_eq!(share.read(handle).unwrap(), b"content");
    // Both nodes are found by their names.
    share.server.nodes.drop_references();
    for id in [node, other] {
        let handle = share.open(id, OFlags::RDONLY).unwrap();
        assert_eq!(share.read(handle).unwrap(), b"content");
    }
}

#[test]
fn a_rename_between_hard_links_changes_nothing() {
    for (name, new_name) in [("one", "other"), ("other", "one")] {
        let (mut share, node, handle) = restored_with("one", b"content");
        fs::hard_link(share.path("one"), share.path("other")).unwrap();
        share.rename(name, fuse::ROOT, new_name).unwrap();
        assert!(share.path("one").exists() && share.path("other").exists());
        assert_eq!(share.read(handle).unwrap(), b"content");
        share.server.nodes.drop_references();
        assert!(share.open(node, OFlags::RDONLY).is_ok());
    }
}

#[test]
fn a_renamed_hard_link_keeps_the_file_open() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, handle) = share.create("one", OFlags::RDWR, 0o644).unwrap();
    share.write(handle, 0, OFlags::empty(), b"content").unwrap();
    // The server knows only the last name of a file.
    share.link(node, "other").unwrap();
    share.unlink("other").unwrap();
    share.rename("one", fuse::ROOT, "moved").unwrap();
    share.restore();
    assert_eq!(share.read(handle).unwrap(), b"content");
}

#[test]
fn a_file_that_the_host_replaced_before_the_snapshot_is_lost() {
    let mut share = Share::new(Access::ReadWrite);
    fs::create_dir(share.path("directory")).unwrap();
    let directory = share.look_up(fuse::ROOT, "directory").unwrap().node;
    let (_, replaced) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    let (_, moved) = share.create("b", OFlags::RDWR, 0o644).unwrap();
    share.rename("b", directory, "b").unwrap();
    fs::remove_file(share.path("a")).unwrap();
    fs::write(share.path("a"), "other").unwrap();
    // The directory of the second file has a different one in its place.
    fs::rename(share.path("directory"), share.path("elsewhere")).unwrap();
    fs::create_dir(share.path("directory")).unwrap();
    fs::write(share.path("directory/b"), "other").unwrap();
    assert_eq!(share.read(replaced).unwrap(), b"");
    assert_eq!(share.read(moved).unwrap(), b"");
    share.restore();
    assert_eq!(share.read(replaced), Err(Errno::STALE));
    assert_eq!(share.read(moved), Err(Errno::STALE));
}

/// Replaces a file by another one with this content, as many programs do to change a file.
fn replace(share: &Share, name: &str, content: &str) {
    fs::write(share.path("replacement"), content).unwrap();
    fs::rename(share.path("replacement"), share.path(name)).unwrap();
}

/// Returns whether the file system for temporary files has identities.
fn has_identities(share: &Share) -> bool {
    share.server.nodes.identity_of_root().is_some()
}

#[test]
fn a_file_that_the_host_replaced_after_the_snapshot_is_lost() {
    let (mut share, node, handle) = restored_with("a", b"old");
    if !has_identities(&share) {
        return;
    }
    replace(&share, "a", "new");
    assert_eq!(share.read(handle), Err(Errno::STALE));
    assert_ne!(share.look_up(fuse::ROOT, "a").unwrap().node, node);

    // The guest looks up the name before it uses the open file.
    let (mut share, node, handle) = restored_with("a", b"old");
    replace(&share, "a", "new");
    assert_ne!(share.look_up(fuse::ROOT, "a").unwrap().node, node);
    assert_eq!(share.read(handle), Err(Errno::STALE));

    // The file system can give the inode number of a removed file to the new one.
    let (mut share, _, handle) = restored_with("a", b"old");
    fs::remove_file(share.path("a")).unwrap();
    fs::write(share.path("a"), "new").unwrap();
    assert_eq!(share.read(handle), Err(Errno::STALE));
}

#[test]
fn a_replaced_file_is_detected_after_two_restores() {
    let (mut share, _, handle) = restored_with("a", b"old");
    if !has_identities(&share) {
        return;
    }
    share.restore();
    replace(&share, "a", "new");
    assert_eq!(share.read(handle), Err(Errno::STALE));
}

#[test]
fn a_file_that_the_host_changed_in_place_remains_open() {
    let (mut share, _, handle) = restored_with("a", b"old");
    fs::write(share.path("a"), "changed").unwrap();
    assert_eq!(share.read(handle).unwrap(), b"changed");
}

#[test]
fn a_copy_of_the_directory_has_the_open_files() {
    let (mut share, _, handle) = restored_with("a", b"content");
    let state = serde_json::to_vec(&share.server.save(usize::MAX)).unwrap();
    let mut copy = Share::new(Access::ReadWrite);
    fs::write(copy.path("a"), "copy").unwrap();
    copy.server.restore(&state).unwrap();
    assert_eq!(copy.read(handle).unwrap(), b"copy");
    assert_eq!(share.read(handle).unwrap(), b"content");
}

#[test]
fn a_state_without_identities_is_accepted() {
    let (mut share, _, handle) = restored_with("a", b"old");
    let mut state = share.server.save(usize::MAX);
    state.directory = None;
    for node in &mut state.nodes {
        node.identity = None;
    }
    let state = serde_json::to_string(&state).unwrap();
    assert!(!state.contains("identity") && !state.contains("directory"));
    share.server.restore(state.as_bytes()).unwrap();
    replace(&share, "a", "new");
    assert_eq!(share.read(handle).unwrap(), b"new");
}
