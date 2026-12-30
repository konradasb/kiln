//! Attempts to use files outside the shared directory, also while the host changes it.

use std::ffi::CString;
use std::time::SystemTime;

use rustix::fs::{Mode, mkfifoat};

use super::*;

/// Returns a server for a directory, and another directory with a secret file and an executable
/// one that the guest must not reach.
fn share_and_secret() -> (Share, TestDirectory) {
    let secret = TestDirectory::new("secret");
    fs::write(secret.join("file"), "secret").unwrap();
    fs::set_permissions(secret.join("file"), fs::Permissions::from_mode(0o640)).unwrap();
    (Share::new(Access::ReadWrite), secret)
}

/// Checks that the guest has not changed the other directory.
#[track_caller]
fn check(secret: &Path, modified: SystemTime) {
    let file = secret.join("file");
    assert_eq!(fs::read(&file).unwrap(), b"secret");
    let metadata = fs::metadata(&file).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o7777, 0o640);
    assert_eq!(metadata.modified().unwrap(), modified);
    assert_eq!(fs::read_dir(secret).unwrap().count(), 1);
}

/// Returns the time of the last change of the secret file.
fn modified(secret: &Path) -> SystemTime {
    let metadata = fs::metadata(secret.join("file")).unwrap();
    metadata.modified().unwrap()
}

#[test]
fn no_request_changes_the_target_of_a_symbolic_link() {
    let (mut share, secret) = share_and_secret();
    let before = modified(&secret);
    symlink(secret.join("file"), share.path("link")).unwrap();
    let link = share.look_up(fuse::ROOT, "link").unwrap().node;
    for valid in [
        fuse::set::MODE,
        fuse::set::SIZE,
        fuse::set::MODIFIED,
        fuse::set::GROUP_ID,
    ] {
        let request = fuse::SetAttributes {
            valid,
            mode: 0o777,
            group_id: getegid().as_raw(),
            ..Default::default()
        };
        // Some changes apply to the link itself.
        let _ = share.send(Operation::SetAttributes, link, &[request.as_bytes()]);
        check(&secret, before);
    }
    for flags in [OFlags::RDONLY, OFlags::RDWR, OFlags::WRONLY | OFlags::TRUNC] {
        assert_eq!(share.open(link, flags), Err(Errno::INVAL));
    }
    share
        .send(Operation::OpenDirectory, link, &[&[0; 8]])
        .unwrap_err();
    check(&secret, before);
}

#[test]
fn a_hard_link_of_a_symbolic_link_is_not_one_of_its_target() {
    let (mut share, secret) = share_and_secret();
    symlink(secret.join("file"), share.path("link")).unwrap();
    let link = share.look_up(fuse::ROOT, "link").unwrap().node;
    if share.link(link, "other").is_ok() {
        let other = fs::symlink_metadata(share.path("other")).unwrap();
        assert!(other.file_type().is_symlink());
    }
    assert_eq!(fs::metadata(secret.join("file")).unwrap().nlink(), 1);
}

/// The host replaces a directory between two requests of the guest. The server knows it by an open
/// directory at first, and only by its name after that.
#[test]
fn a_directory_that_becomes_a_symbolic_link_is_not_followed() {
    let (mut share, secret) = share_and_secret();
    let before = modified(&secret);
    fs::create_dir(share.path("directory")).unwrap();
    fs::write(share.path("directory/file"), "public").unwrap();
    let directory = share.look_up(fuse::ROOT, "directory").unwrap().node;
    let file = share.look_up(directory, "file").unwrap().node;
    fs::rename(share.path("directory"), share.path("moved")).unwrap();
    symlink(&*secret, share.path("directory")).unwrap();
    for _ in 0..2 {
        if let Ok(handle) = share.open(file, OFlags::RDWR) {
            assert_eq!(share.read(handle).unwrap(), b"public");
        }
        let request = fuse::MakeDirectory {
            mode: 0o755,
            umask: 0,
        };
        let parts = [request.as_bytes(), &text("new")];
        let _ = share.send(Operation::MakeDirectory, directory, &parts);
        let _ = share.send(Operation::Unlink, directory, &[&text("file")]);
        check(&secret, before);
        share.server.nodes.drop_references();
    }
    let error = share.look_up(directory, "file").unwrap_err();
    assert!(
        [Errno::STALE, Errno::NOTDIR, Errno::LOOP].contains(&error),
        "{error}"
    );
}

#[test]
fn a_file_that_becomes_a_fifo_does_not_block_the_server() {
    let mut share = Share::new(Access::ReadWrite);
    fs::write(share.path("file"), "content").unwrap();
    let node = share.look_up(fuse::ROOT, "file").unwrap().node;
    fs::remove_file(share.path("file")).unwrap();
    mkfifoat(open(&share.directory), "file", Mode::RWXU).unwrap();
    for flags in [OFlags::RDONLY, OFlags::RDWR, OFlags::WRONLY] {
        share.open(node, flags).unwrap_err();
    }
    let fifo = share.look_up(fuse::ROOT, "file").unwrap().node;
    assert_eq!(share.open(fifo, OFlags::RDONLY), Err(Errno::INVAL));
}

/// Some file systems ignore characters in names. No such name may become `..`.
#[test]
fn a_name_with_ignored_characters_does_not_become_the_parent() {
    let mut share = Share::new(Access::ReadWrite);
    fs::write(share.path("file"), "content").unwrap();
    for name in [
        ".\u{200c}.",
        "..\u{200d}",
        "\u{feff}..",
        ".\u{ad}.",
        "\u{2025}",
        "\u{2024}\u{2024}",
        "..\u{2215}file",
        "..\u{ff0f}file",
        "..namedfork",
        "..:",
    ] {
        let found = share.look_up(fuse::ROOT, name);
        assert_eq!(found.unwrap_err(), Errno::NOENT, "{name:?}");
    }
    let name = CString::new(b"..\xff".to_vec()).unwrap();
    let parts = [name.as_bytes_with_nul()];
    share
        .send(Operation::Lookup, fuse::ROOT, &parts)
        .unwrap_err();
}
