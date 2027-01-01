//! Tests of the server with requests of a guest on a directory of the host.

#[cfg(target_os = "macos")]
mod equal_names;
mod extended_attributes;
mod hard_links;
mod isolation;
mod listings;
mod name_changes;
mod requests;
mod restores;
mod saved_states;

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use kiln_test_files::TestDirectory;
use rustix::fs::OFlags;
use rustix::process::{getegid, geteuid};
use zerocopy::{FromBytes, IntoBytes};

use super::*;
use crate::system::{error_for_guest, open_flags_for_guest};

/// `RENAME_NOREPLACE` of Linux.
const NO_REPLACE: u32 = 1;

/// `RENAME_EXCHANGE` of Linux.
const EXCHANGE: u32 = 2;

/// A shared directory, and the server for it.
struct Share {
    /// The directory.
    directory: TestDirectory,
    /// The server.
    server: Server,
}

/// Returns the privileges of this process.
fn privileges() -> Privileges {
    Privileges {
        max_descriptors: 16 << 10,
        max_open_files: usize::MAX,
        can_change_owners: geteuid().is_root(),
        forks: ServerForks::Refused,
    }
}

impl Share {
    /// Returns an empty shared directory.
    fn new(access: Access) -> Self {
        let directory = TestDirectory::new("file-server");
        let server = Server::new(
            open(&directory),
            access,
            ExtendedAttributes::Supported,
            privileges(),
        );
        Self { directory, server }
    }

    /// Returns the path of a file in the directory.
    fn path(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    /// Sends a request with these parts, and returns the payload of the reply.
    fn send(&mut self, operation: Operation, node: u64, parts: &[&[u8]]) -> Result<Vec<u8>, Errno> {
        let header = RequestHeader {
            operation: number_of(operation),
            unique: 7,
            node,
            user_id: 1234,
            group_id: 2345,
            ..Default::default()
        };
        let mut request = header.as_bytes().to_vec();
        request.extend(parts.concat());
        let frame = self.server.answer(&request, 1 << 16, None);
        let (header, reply) = crate::ReplyHeader::read_from_prefix(frame).unwrap();
        let size = header.size;
        assert_eq!(reply.len(), usize::try_from(size).unwrap());
        let (reply, payload) = fuse::ReplyHeader::read_from_prefix(reply).unwrap();
        assert_eq!((reply.size, reply.unique), (size, 7));
        match reply.error {
            0 => Ok(payload.to_vec()),
            error => {
                // Two errors of macOS can have the same number in the guest. The tests use the
                // name of Linux, which has the greater number of both.
                let numbers = (1..35).chain((35..200).rev());
                let mut errors = numbers.map(Errno::from_raw_os_error);
                Err(errors
                    .find(|host| error_for_guest(*host) == -error)
                    .unwrap())
            }
        }
    }

    /// Looks up a name.
    fn look_up(&mut self, parent: u64, name: &str) -> Result<fuse::Entry, Errno> {
        let entry = self.send(Operation::Lookup, parent, &[&text(name)])?;
        Ok(fuse::Entry::read_from_bytes(&entry).unwrap())
    }

    /// Opens a file and returns its handle.
    fn open(&mut self, node: u64, flags: OFlags) -> Result<u64, Errno> {
        let request = fuse::Open {
            flags: open_flags_for_guest(flags),
            unused: 0,
        };
        let opened = self.send(Operation::Open, node, &[request.as_bytes()])?;
        Ok(fuse::Opened::read_from_bytes(&opened).unwrap().handle)
    }

    /// Creates a file and returns its node and its handle.
    fn create(&mut self, name: &str, flags: OFlags, mode: u32) -> Result<(u64, u64), Errno> {
        let request = fuse::Create {
            flags: open_flags_for_guest(flags),
            mode,
            ..Default::default()
        };
        let parts = [request.as_bytes(), &text(name)];
        let reply = self.send(Operation::Create, fuse::ROOT, &parts)?;
        let (entry, rest) = fuse::Entry::read_from_prefix(&reply).unwrap();
        let opened = fuse::Opened::read_from_bytes(rest).unwrap();
        Ok((entry.node, opened.handle))
    }

    /// Reads from an open file.
    fn read(&mut self, handle: u64) -> Result<Vec<u8>, Errno> {
        let request = fuse::Transfer {
            handle,
            size: 4096,
            ..Default::default()
        };
        self.send(Operation::Read, 0, &[request.as_bytes()])
    }

    /// Returns the grant for the file of a read, if the server passes it to the device.
    fn grant_for_read(&mut self, handle: u64) -> Option<FileGrant> {
        let header = RequestHeader {
            operation: number_of(Operation::Read),
            ..Default::default()
        };
        let request = fuse::Transfer {
            handle,
            ..Default::default()
        };
        let request = [header.as_bytes(), request.as_bytes()].concat();
        let shared = self.server.file_to_share(&request);
        shared.map(|(_, grant)| grant)
    }

    /// Writes to an open file at an offset.
    fn write(
        &mut self,
        handle: u64,
        offset: u64,
        flags: OFlags,
        content: &[u8],
    ) -> Result<(), Errno> {
        let request = fuse::Transfer {
            handle,
            offset,
            size: u32::try_from(content.len()).unwrap(),
            flags: open_flags_for_guest(flags),
            ..Default::default()
        };
        self.send(Operation::Write, 0, &[request.as_bytes(), content])
            .map(drop)
    }

    /// Removes a file.
    fn unlink(&mut self, name: &str) -> Result<(), Errno> {
        self.send(Operation::Unlink, fuse::ROOT, &[&text(name)])
            .map(drop)
    }

    /// Creates a hard link of a node.
    fn link(&mut self, node: u64, name: &str) -> Result<(), Errno> {
        let request = fuse::Link { node };
        let parts = [request.as_bytes(), &text(name)];
        self.send(Operation::Link, fuse::ROOT, &parts).map(drop)
    }

    /// Renames a file.
    fn rename(&mut self, name: &str, directory: u64, new_name: &str) -> Result<(), Errno> {
        let request = fuse::Rename { directory };
        let parts = [request.as_bytes(), &text(name), &text(new_name)];
        self.send(Operation::Rename, fuse::ROOT, &parts).map(drop)
    }

    /// Renames a file within the shared directory with these flags.
    fn rename_with(&mut self, name: &str, new_name: &str, flags: u32) -> Result<(), Errno> {
        let request = fuse::RenameWithFlags {
            directory: fuse::ROOT,
            flags,
            padding: 0,
        };
        let parts = [request.as_bytes(), &text(name), &text(new_name)];
        self.send(Operation::RenameWithFlags, fuse::ROOT, &parts)
            .map(drop)
    }

    /// Replaces the server with a restored one.
    fn restore(&mut self) {
        let state = self.server.save(usize::MAX);
        self.restore_from(&state);
    }

    /// Replaces the server with one that has this state.
    fn restore_from(&mut self, state: &SavedFiles) {
        let state = serde_json::to_vec(state).unwrap();
        self.server = Server::new(
            open(&self.directory),
            Access::ReadWrite,
            ExtendedAttributes::Supported,
            privileges(),
        );
        self.server.restore(&state).unwrap();
    }

    /// Lists a directory, with the node of each entry.
    fn list(&mut self, node: u64) -> Vec<(String, u64)> {
        let opened = self
            .send(Operation::OpenDirectory, node, &[&[0; 8]])
            .unwrap();
        let handle = fuse::Opened::read_from_bytes(&opened).unwrap().handle;
        let (mut entries, mut offset) = (Vec::new(), 0);
        loop {
            let request = fuse::Transfer {
                handle,
                offset,
                // The buffer has room for a few entries.
                size: 512,
                ..Default::default()
            };
            let parts = [request.as_bytes()];
            let reply = self
                .send(Operation::ReadDirectoryPlus, node, &parts)
                .unwrap();
            if reply.is_empty() {
                return entries;
            }
            let mut rest = &reply[..];
            while !rest.is_empty() {
                let (found, after) = fuse::Entry::read_from_prefix(rest).unwrap();
                let (entry, after) = fuse::DirectoryEntry::read_from_prefix(after).unwrap();
                let length = usize::try_from(entry.name_length).unwrap();
                let name = String::from_utf8(after[..length].to_vec()).unwrap();
                entries.push((name, found.node));
                offset = entry.next;
                rest = &after[length.next_multiple_of(8)..];
            }
            // A restore between two parts does not change the listing.
            self.restore();
        }
    }
}

/// Opens a directory.
fn open(path: &Path) -> OwnedFd {
    fs::File::open(path).unwrap().into()
}

/// Returns a name in the format of a request.
fn text(name: &str) -> Vec<u8> {
    [name.as_bytes(), b"\0"].concat()
}

/// Returns the number of an operation.
fn number_of(operation: Operation) -> u32 {
    let mut numbers = 0..100;
    let found = numbers.find(|number| Operation::from_number(*number) == Some(operation));
    found.unwrap()
}

#[test]
fn a_new_file_has_what_was_written() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, handle) = share.create("a", OFlags::RDWR, 0o640).unwrap();
    share.write(handle, 2, OFlags::empty(), b"cd").unwrap();
    share.write(handle, 0, OFlags::empty(), b"ab").unwrap();
    assert_eq!(share.read(handle).unwrap(), b"abcd");
    // Another process has appended to the file meanwhile.
    fs::write(share.path("a"), "abcdef").unwrap();
    share.write(handle, 4, OFlags::APPEND, b"gh").unwrap();
    assert_eq!(fs::read(share.path("a")).unwrap(), b"abcdefgh");
    let metadata = fs::metadata(share.path("a")).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o7777, 0o640);
    if geteuid().is_root() {
        assert_eq!((metadata.uid(), metadata.gid()), (1234, 2345));
    }
    let entry = share.look_up(fuse::ROOT, "a").unwrap();
    assert_eq!((entry.node, entry.attributes.size), (node, 8));
}

#[test]
fn names_cannot_leave_the_directory() {
    let mut share = Share::new(Access::ReadWrite);
    for name in ["..", ".", "", "/etc", "../x"] {
        let error = share.look_up(fuse::ROOT, name).unwrap_err();
        assert_eq!(error, Errno::INVAL, "{name}");
        let error = share.create(name, OFlags::RDWR, 0o644).unwrap_err();
        assert_eq!(error, Errno::INVAL, "{name}");
        assert_eq!(share.rename(name, fuse::ROOT, "a"), Err(Errno::INVAL));
        assert_eq!(share.rename("a", fuse::ROOT, name), Err(Errno::INVAL));
        assert_eq!(share.unlink(name), Err(Errno::INVAL));
    }
}

#[test]
fn symbolic_links_are_not_followed() {
    let mut share = Share::new(Access::ReadWrite);
    symlink("/etc", share.path("etc")).unwrap();
    symlink("/etc/passwd", share.path("passwd")).unwrap();
    let link = share.look_up(fuse::ROOT, "etc").unwrap();
    assert_eq!(
        share.look_up(link.node, "passwd").unwrap_err(),
        Errno::NOTDIR
    );
    let target = share.send(Operation::ReadLink, link.node, &[]).unwrap();
    assert_eq!(target, b"/etc");
    let link = share.look_up(fuse::ROOT, "passwd").unwrap();
    assert_eq!(share.open(link.node, OFlags::RDONLY), Err(Errno::INVAL));
    let error = share.create("passwd", OFlags::RDWR, 0o644).unwrap_err();
    assert_eq!(error, Errno::INVAL);

    // Symbolic links that replace a file are not followed either.
    fs::write(share.path("file"), "mine").unwrap();
    let file = share.look_up(fuse::ROOT, "file").unwrap();
    fs::remove_file(share.path("file")).unwrap();
    symlink("/etc/passwd", share.path("file")).unwrap();
    assert_eq!(share.open(file.node, OFlags::RDONLY), Err(Errno::STALE));
}

#[test]
fn a_guest_cannot_set_the_set_user_id_bit() {
    let mut share = Share::new(Access::ReadWrite);
    let error = share.create("a", OFlags::RDWR, 0o4755).unwrap_err();
    assert_eq!(error, Errno::PERM);
    let (node, _) = share.create("a", OFlags::RDWR, 0o755).unwrap();
    let mut change = |mode| {
        let request = fuse::SetAttributes {
            valid: fuse::set::MODE,
            mode,
            ..Default::default()
        };
        let parts = [request.as_bytes()];
        share.send(Operation::SetAttributes, node, &parts).map(drop)
    };
    assert_eq!(change(0o4755), Err(Errno::PERM));
    assert_eq!(change(0o2755), Err(Errno::PERM));
    assert_eq!(change(0o700), Ok(()));
    let device = fuse::MakeNode {
        mode: 0o020_666,
        device: 0x103,
        ..Default::default()
    };
    let parts = [device.as_bytes(), &text("null")];
    let error = share.send(Operation::MakeNode, fuse::ROOT, &parts);
    assert_eq!(error, Err(Errno::PERM));
}

#[test]
fn a_read_only_directory_does_not_change() {
    let mut share = Share::new(Access::ReadOnly);
    fs::write(share.path("a"), "content").unwrap();
    let file = share.look_up(fuse::ROOT, "a").unwrap();
    let handle = share.open(file.node, OFlags::RDONLY).unwrap();
    assert_eq!(share.read(handle).unwrap(), b"content");
    for flags in [OFlags::RDWR, OFlags::WRONLY, OFlags::TRUNC] {
        assert_eq!(share.open(file.node, flags), Err(Errno::ROFS));
    }
    assert_eq!(share.unlink("a"), Err(Errno::ROFS));
    let error = share.create("b", OFlags::RDWR, 0o644).unwrap_err();
    assert_eq!(error, Errno::ROFS);
    assert_eq!(fs::read(share.path("a")).unwrap(), b"content");
}

#[test]
fn a_directory_is_listed_in_parts() {
    let mut share = Share::new(Access::ReadWrite);
    let mut expected: Vec<_> = (0..50).map(|number| format!("file-{number}")).collect();
    for name in &expected {
        fs::write(share.path(name), "").unwrap();
    }
    let list = share.list(fuse::ROOT);
    for (name, node) in &list {
        let is_special = name == "." || name == "..";
        assert_eq!(*node == 0, is_special, "{name}");
    }
    let mut names: Vec<_> = list.into_iter().map(|(name, _)| name).collect();
    expected.extend([".".to_owned(), "..".to_owned()]);
    names.sort();
    expected.sort();
    assert_eq!(names, expected);
}

#[test]
fn a_file_that_the_host_has_replaced_gets_no_hard_link() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, _) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    fs::write(share.path("new"), "other").unwrap();
    fs::rename(share.path("new"), share.path("a")).unwrap();
    assert_eq!(share.link(node, "b"), Err(Errno::STALE));
    assert!(!share.path("b").exists());
}

#[test]
fn open_files_survive_a_restore() {
    let mut share = Share::new(Access::ReadWrite);
    fs::create_dir(share.path("directory")).unwrap();
    let directory = share.look_up(fuse::ROOT, "directory").unwrap().node;
    let (node, handle) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    share.write(handle, 0, OFlags::empty(), b"content").unwrap();
    share.rename("a", directory, "b").unwrap();
    let (_, removed) = share.create("removed", OFlags::RDWR, 0o644).unwrap();
    share.unlink("removed").unwrap();
    share.write(removed, 0, OFlags::empty(), b"still").unwrap();
    assert_eq!(share.read(removed).unwrap(), b"still");

    share.restore();
    assert_eq!(share.read(handle).unwrap(), b"content");
    assert_eq!(share.look_up(directory, "b").unwrap().node, node);
    // No name on the host refers to this file any more.
    assert_eq!(share.read(removed), Err(Errno::STALE));
    // New handles do not reuse the numbers of old ones.
    let (new, _) = share.create("new", OFlags::RDWR, 0o644).unwrap();
    assert!(new > node);
}

#[test]
fn files_are_reopened_after_their_descriptors_are_closed() {
    let mut share = Share::new(Access::ReadWrite);
    share.server.nodes = Nodes::new(
        Rc::new(FileReference::of_open_file(open(&share.directory))),
        2,
    );
    let mut parent = fuse::ROOT;
    let mut nodes = Vec::new();
    for depth in 0..10 {
        let request = fuse::MakeDirectory {
            mode: 0o755,
            umask: 0,
        };
        let name = text(&format!("directory-{depth}"));
        let parts = [request.as_bytes(), &name];
        let entry = share
            .send(Operation::MakeDirectory, parent, &parts)
            .unwrap();
        parent = fuse::Entry::read_from_bytes(&entry).unwrap().node;
        nodes.push(parent);
    }
    assert!(share.server.descriptors().len() <= 3);
    for (depth, node) in nodes.iter().enumerate().take(9) {
        let entry = share.look_up(*node, &format!("directory-{}", depth + 1));
        assert_eq!(entry.unwrap().node, nodes[depth + 1]);
    }
    // A file that the host has replaced is detected.
    fs::rename(share.path("directory-0"), share.path("elsewhere")).unwrap();
    fs::create_dir(share.path("directory-0")).unwrap();
    share.server.nodes.drop_references();
    assert_eq!(share.look_up(nodes[0], "x").unwrap_err(), Errno::STALE);
}

#[test]
fn a_node_is_removed_with_its_last_lookup() {
    let mut share = Share::new(Access::ReadWrite);
    fs::write(share.path("a"), "").unwrap();
    let node = share.look_up(fuse::ROOT, "a").unwrap().node;
    assert_eq!(share.look_up(fuse::ROOT, "a").unwrap().node, node);
    share.server.nodes.forget(node, 1);
    assert!(share.open(node, OFlags::RDONLY).is_ok());
    share.server.nodes.forget(node, 5);
    assert_eq!(share.open(node, OFlags::RDONLY), Err(Errno::STALE));
    assert_ne!(share.look_up(fuse::ROOT, "a").unwrap().node, node);
}

/// Requests a whiteout, which marks a deleted file of an overlay file system.
fn make_whiteout(share: &mut Share) -> Result<(), Errno> {
    let whiteout = fuse::MakeNode {
        mode: 0o020_000,
        ..Default::default()
    };
    let parts = [whiteout.as_bytes(), &text("deleted")];
    let result = share.send(Operation::MakeNode, fuse::ROOT, &parts);
    result.map(drop)
}

/// `RENAME_WHITEOUT` of Linux.
const WHITEOUT: u32 = 4;

#[test]
#[cfg(target_os = "linux")]
fn an_overlay_file_system_can_replace_files() {
    use std::os::unix::fs::FileTypeExt;

    let is_whiteout = |path: PathBuf| {
        let metadata = fs::symlink_metadata(path).unwrap();
        metadata.file_type().is_char_device() && metadata.rdev() == 0
    };
    let mut share = Share::new(Access::ReadWrite);
    make_whiteout(&mut share).unwrap();
    assert!(is_whiteout(share.path("deleted")));
    let (node, _) = share.create("other", OFlags::RDWR, 0o644).unwrap();
    share.rename_with("other", "moved", WHITEOUT).unwrap();
    assert!(is_whiteout(share.path("other")));
    assert_eq!(share.look_up(fuse::ROOT, "moved").unwrap().node, node);
}

/// Only root can create such files on macOS.
#[test]
#[cfg(target_os = "macos")]
fn an_overlay_file_system_cannot_mark_deleted_files() {
    let mut share = Share::new(Access::ReadWrite);
    assert_eq!(make_whiteout(&mut share), Err(Errno::PERM));
    share.create("other", OFlags::RDWR, 0o644).unwrap();
    let result = share.rename_with("other", "moved", WHITEOUT);
    assert_eq!(result, Err(Errno::INVAL));
    assert!(share.path("other").exists());
}

#[test]
fn a_guest_exchanges_two_files() {
    let mut share = Share::new(Access::ReadWrite);
    let (one, handle) = share.create("one", OFlags::RDWR, 0o644).unwrap();
    share.write(handle, 0, OFlags::empty(), b"1").unwrap();
    let (other, _) = share.create("other", OFlags::RDWR, 0o644).unwrap();
    share.rename_with("one", "other", EXCHANGE).unwrap();
    // The server finds both files by their new names.
    share.server.nodes.drop_references();
    let handle = share.open(one, OFlags::RDONLY).unwrap();
    assert_eq!(share.read(handle).unwrap(), b"1");
    let handle = share.open(other, OFlags::RDONLY).unwrap();
    assert_eq!(share.read(handle).unwrap(), b"");
    assert_eq!(fs::read(share.path("other")).unwrap(), b"1");

    let refused = share.rename_with("one", "other", NO_REPLACE);
    assert_eq!(refused, Err(Errno::EXIST));
    let unknown = share.rename_with("one", "a", 1 << 3);
    assert_eq!(unknown, Err(Errno::INVAL));
}

#[test]
fn a_file_is_passed_from_the_second_transfer_on() {
    let mut guest = Share::new(Access::ReadWrite);
    let (_, handle) = guest.create("file", OFlags::RDWR, 0o644).unwrap();
    assert_eq!(guest.grant_for_read(handle), None);
    // The server has to check the capabilities of a program before each write.
    assert_eq!(guest.grant_for_read(handle), Some(FileGrant::Reads));
    guest.server.extended_attributes = ExtendedAttributes::Unsupported;
    let all = Some(FileGrant::ReadsAndWrites);
    assert_eq!(guest.grant_for_read(handle), all);
    // A restored server opens the file again.
    guest.restore();
    guest.server.extended_attributes = ExtendedAttributes::Unsupported;
    assert_eq!(guest.grant_for_read(handle), None);
    assert_eq!(guest.grant_for_read(handle), all);
    assert_eq!(guest.grant_for_read(handle + 1), None);
    // The device writes in pieces, each of which would sync the file.
    let (_, synchronous) = guest
        .create("other", OFlags::RDWR | OFlags::DSYNC, 0o644)
        .unwrap();
    assert_eq!(guest.grant_for_read(synchronous), None);
    assert_eq!(guest.grant_for_read(synchronous), Some(FileGrant::Reads));
}

/// The device would otherwise replace the content of a set-user-ID program of the host.
#[test]
#[cfg(target_os = "macos")]
fn a_server_with_the_privileges_of_root_writes_itself() {
    let mut guest = Share::new(Access::ReadWrite);
    guest.server.extended_attributes = ExtendedAttributes::Unsupported;
    let (_, handle) = guest.create("file", OFlags::RDWR, 0o644).unwrap();
    guest.server.can_change_owners = true;
    assert_eq!(guest.grant_for_read(handle), None);
    assert_eq!(guest.grant_for_read(handle), Some(FileGrant::Reads));
}

#[test]
fn a_directory_is_not_passed() {
    let mut guest = Share::new(Access::ReadWrite);
    let opened = guest.send(Operation::OpenDirectory, fuse::ROOT, &[&[0; 8]]);
    let handle = fuse::Opened::read_from_bytes(&opened.unwrap())
        .unwrap()
        .handle;
    // The kernel of a hostile guest can also open it as a file.
    let as_file = guest.open(fuse::ROOT, OFlags::RDONLY).unwrap();
    for handle in [handle, handle, as_file, as_file] {
        assert_eq!(guest.grant_for_read(handle), None);
    }
}

/// Both processes continue their listings of the same directory.
#[test]
#[cfg(target_os = "linux")]
fn a_forked_server_has_its_own_position_in_a_directory() {
    let mut share = Share::new(Access::ReadWrite);
    let opened = share.send(Operation::OpenDirectory, fuse::ROOT, &[&[0; 8]]);
    let handle = fuse::Opened::read_from_bytes(&opened.unwrap())
        .unwrap()
        .handle;
    let Server { handles, nodes, .. } = &mut share.server;
    // A forked process inherits this descriptor, whose position it shares.
    let of_parent = handles.file(handle, nodes).unwrap();
    share.server.separate();
    let Server { handles, nodes, .. } = &mut share.server;
    let of_child = handles.file(handle, nodes).unwrap();
    let mut buffer = Vec::with_capacity(1 << 10);
    let mut entries = rustix::fs::RawDir::new(&of_parent, buffer.spare_capacity_mut());
    entries.next().unwrap().unwrap();
    assert_ne!(rustix::fs::tell(&of_parent), Ok(0));
    assert_eq!(rustix::fs::tell(&of_child), Ok(0));
}

/// The server refers to most files by their name in an open directory, whose own node can lose its
/// reference before those of the files.
#[test]
#[cfg(target_os = "macos")]
fn a_forked_server_keeps_the_directories_of_its_files() {
    let mut share = Share::new(Access::ReadWrite);
    let root = Rc::new(FileReference::of_open_file(open(&share.directory)));
    share.server.nodes = Nodes::new(root, 2);
    fs::create_dir(share.path("directory")).unwrap();
    let directory = share.look_up(fuse::ROOT, "directory").unwrap().node;
    for name in ["a", "b"] {
        fs::write(share.path("directory").join(name), "").unwrap();
        share.look_up(directory, name).unwrap();
    }
    // The shared directory, and that of both files.
    assert_eq!(share.server.descriptors().len(), 2);
}

#[test]
fn a_forked_server_keeps_a_removed_directory_open() {
    let mut share = Share::new(Access::ReadWrite);
    fs::create_dir(share.path("removed")).unwrap();
    let node = share.look_up(fuse::ROOT, "removed").unwrap().node;
    let opened = share.send(Operation::OpenDirectory, node, &[&[0; 8]]);
    let handle = fuse::Opened::read_from_bytes(&opened.unwrap())
        .unwrap()
        .handle;
    share
        .send(Operation::RemoveDirectory, fuse::ROOT, &[&text("removed")])
        .unwrap();
    let request = fuse::Transfer {
        handle,
        size: 512,
        ..Default::default()
    };
    let parts = [request.as_bytes()];
    // Such a directory has no entries, not even `.`. Linux reports an error, which the C library
    // of the guest treats as the end.
    let is_empty = |reply: Result<Vec<u8>, Errno>| match reply {
        Ok(entries) => entries.is_empty(),
        Err(error) => error == Errno::NOENT,
    };
    let of_parent = share.send(Operation::ReadDirectory, node, &parts);
    assert!(is_empty(of_parent));
    share.server.separate();
    let of_child = share.send(Operation::ReadDirectory, node, &parts);
    assert!(is_empty(of_child));
}
