//! Requests that Linux sends rarely, and invalid ones.

use std::os::unix::net::UnixListener;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustix::fs::{FileType, Mode, fstatvfs};

use super::*;
use crate::fuse::{DATA_ONLY, set};
use crate::system::make_node;

impl Share {
    /// Changes attributes of a node.
    fn change(&mut self, node: u64, request: &fuse::SetAttributes) -> Result<(), Errno> {
        self.send(Operation::SetAttributes, node, &[request.as_bytes()])
            .map(drop)
    }

    /// Creates a directory, and returns its node and its permission bits.
    fn make_directory(&mut self, parent: u64, name: &str, mode: u32) -> (u64, u32) {
        let request = fuse::MakeDirectory { mode, umask: 0 };
        let parts = [request.as_bytes(), &text(name)];
        let entry = self.send(Operation::MakeDirectory, parent, &parts);
        let entry = fuse::Entry::read_from_bytes(&entry.unwrap()).unwrap();
        (entry.node, entry.attributes.mode & 0o7777)
    }
}

/// Returns the times of the last access and the last write.
fn times(path: &Path) -> [SystemTime; 2] {
    let metadata = fs::metadata(path).unwrap();
    [metadata.accessed().unwrap(), metadata.modified().unwrap()]
}

#[test]
fn a_guest_changes_each_time_on_its_own() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, _) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    let path = share.path("a");
    let old = fuse::SetAttributes {
        valid: set::ACCESSED | set::MODIFIED,
        accessed: 1000,
        accessed_ns: 5,
        modified: 2000,
        // The kernel would interpret this value as the current time.
        modified_ns: (1 << 30) - 1,
        ..Default::default()
    };
    share.change(node, &old).unwrap();
    let accessed = UNIX_EPOCH + Duration::new(1000, 5);
    let modified = UNIX_EPOCH + Duration::new(2000, 999_999_999);
    assert_eq!(times(&path), [accessed, modified]);

    // The current time of the host. File systems store the time of the last clock tick.
    let started = SystemTime::now() - Duration::from_secs(1);
    let now = |valid| fuse::SetAttributes {
        valid,
        ..Default::default()
    };
    share
        .change(node, &now(set::MODIFIED | set::MODIFIED_NOW))
        .unwrap();
    let [unchanged, current] = times(&path);
    assert_eq!(unchanged, accessed);
    assert!(current >= started);
    share.change(node, &old).unwrap();
    share
        .change(node, &now(set::ACCESSED | set::ACCESSED_NOW))
        .unwrap();
    let [current, unchanged] = times(&path);
    assert_eq!(unchanged, modified);
    assert!(current >= started);
}

#[test]
fn an_open_file_can_change_after_the_host_has_replaced_it() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, handle) = share.create("log", OFlags::RDWR, 0o644).unwrap();
    share.write(handle, 0, OFlags::empty(), b"content").unwrap();
    let old = fs::File::open(share.path("log")).unwrap();
    fs::write(share.path("new"), "other").unwrap();
    fs::rename(share.path("new"), share.path("log")).unwrap();
    let request = fuse::SetAttributes {
        valid: set::SIZE | set::HANDLE | set::MODIFIED | set::GROUP_ID,
        handle,
        size: 3,
        modified: 2000,
        group_id: getegid().as_raw(),
        ..Default::default()
    };
    share.change(node, &request).unwrap();
    let changed = old.metadata().unwrap();
    assert_eq!((changed.len(), changed.mtime()), (3, 2000));
    assert_eq!(fs::read(share.path("log")).unwrap(), b"other");
    let modified = fs::metadata(share.path("log")).unwrap().mtime();
    assert_ne!(modified, 2000);
}

#[test]
fn a_file_without_read_permission_can_change() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, _) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    let path = share.path("a");
    // Without the privileges of root, the server can open the file only for writes, or not at all.
    for mode in [0o200, 0] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        let request = fuse::SetAttributes {
            valid: set::GROUP_ID,
            group_id: getegid().as_raw(),
            ..Default::default()
        };
        share.change(node, &request).unwrap();
    }
}

#[test]
fn the_number_of_no_user_is_refused() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, _) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    for valid in [set::USER_ID, set::GROUP_ID] {
        let request = fuse::SetAttributes {
            valid,
            user_id: u32::MAX,
            group_id: u32::MAX,
            ..Default::default()
        };
        assert_eq!(share.change(node, &request), Err(Errno::INVAL));
    }
}

/// Returns a request that changes the mode.
fn mode(mode: u32) -> fuse::SetAttributes {
    fuse::SetAttributes {
        valid: set::MODE,
        mode,
        ..Default::default()
    }
}

/// Returns the permission bits of a file, with the set-user-ID, set-group-ID and sticky bits.
fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
fn a_mode_with_the_set_user_id_bit_is_refused_for_a_file_that_has_it() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, _) = share.create("a", OFlags::RDWR, 0o755).unwrap();
    let path = share.path("a");
    for old in [0o4755, 0o2755, 0o6755] {
        fs::set_permissions(&path, fs::Permissions::from_mode(old)).unwrap();
        for new in [old, old & !0o055, old | 0o020] {
            assert_eq!(share.change(node, &mode(new)), Err(Errno::PERM), "{new:o}");
            assert_eq!(mode_of(&path), old);
        }
        share.change(node, &mode(0o755)).unwrap();
        assert_eq!(mode_of(&path), 0o755);
    }
}

#[test]
fn the_mode_of_an_open_file_without_a_name_can_change() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, _) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    share.unlink("a").unwrap();
    share.change(node, &mode(0o600)).unwrap();
    let request = fuse::GetAttributes::default();
    let reply = share.send(Operation::GetAttributes, node, &[request.as_bytes()]);
    let reply = fuse::AttributesReply::read_from_bytes(&reply.unwrap()).unwrap();
    assert_eq!(reply.attributes.mode & 0o7777, 0o600);
    let refused = share.change(node, &mode(0o4755));
    assert_eq!(refused, Err(Errno::PERM));
}

#[test]
fn the_mode_of_a_file_without_read_permission_can_change() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, _) = share.create("a", OFlags::RDWR, 0o200).unwrap();
    share.change(node, &mode(0o600)).unwrap();
    assert_eq!(mode_of(&share.path("a")), 0o600);
}

#[test]
fn the_mode_of_a_socket_or_fifo_cannot_change() {
    let mut share = Share::new(Access::ReadWrite);
    // Not every system lets a guest create a socket, so the host creates both.
    let _socket = UnixListener::bind(share.path("socket")).unwrap();
    let directory = open(&share.directory);
    make_node(&directory, c"fifo", FileType::Fifo, Mode::empty()).unwrap();
    for name in ["socket", "fifo"] {
        fs::set_permissions(share.path(name), fs::Permissions::from_mode(0o644)).unwrap();
        let node = share.look_up(fuse::ROOT, name).unwrap().node;
        let refused = share.change(node, &mode(0o600));
        assert_eq!(refused, Err(Errno::OPNOTSUPP), "{name}");
        assert_eq!(mode_of(&share.path(name)), 0o644, "{name}");
    }
}

#[test]
fn a_directory_can_have_the_set_group_id_bit() {
    let mut share = Share::new(Access::ReadWrite);
    let path = share.path("directory");
    fs::create_dir(&path).unwrap();
    let node = share.look_up(fuse::ROOT, "directory").unwrap().node;
    share.change(node, &mode(0o2750)).unwrap();
    assert_eq!(mode_of(&path), 0o2750);
}

#[test]
fn a_new_directory_has_its_special_bits() {
    let mut share = Share::new(Access::ReadWrite);
    assert_eq!(share.make_directory(fuse::ROOT, "own", 0o1755).1, 0o1755);
    let (shared, permissions) = share.make_directory(fuse::ROOT, "shared", 0o755);
    assert_eq!(permissions, 0o755);
    share.change(shared, &mode(0o2775)).unwrap();
    // The group applies to the whole tree.
    let (child, permissions) = share.make_directory(shared, "child", 0o755);
    assert_eq!(permissions, 0o2755);
    assert_eq!(share.make_directory(child, "child", 0o1700).1, 0o3700);
}

#[test]
fn a_new_owner_changes_only_the_privileges_of_files() {
    let mut share = Share::new(Access::ReadWrite);
    fs::create_dir(share.path("directory")).unwrap();
    fs::write(share.path("program"), "").unwrap();
    let attributes = fs::metadata(share.path("program")).unwrap();
    let request = fuse::SetAttributes {
        valid: set::USER_ID | set::GROUP_ID,
        user_id: attributes.uid(),
        group_id: attributes.gid(),
        ..Default::default()
    };
    for (name, before, after) in [
        ("directory", 0o2775, 0o2775),
        ("directory", 0o1777, 0o1777),
        ("program", 0o6755, 0o755),
        ("program", 0o644, 0o644),
    ] {
        fs::set_permissions(share.path(name), fs::Permissions::from_mode(before)).unwrap();
        let node = share.look_up(fuse::ROOT, name).unwrap().node;
        share.change(node, &request).unwrap();
        assert_eq!(mode_of(&share.path(name)), after, "{name} {before:o}");
    }
}

#[test]
fn a_listing_without_attributes_has_all_entries() {
    let mut share = Share::new(Access::ReadWrite);
    fs::write(share.path("a"), "").unwrap();
    fs::create_dir(share.path("directory")).unwrap();
    symlink("a", share.path("symbolic-link")).unwrap();
    let opened = share.send(Operation::OpenDirectory, fuse::ROOT, &[&[0; 8]]);
    let opened = fuse::Opened::read_from_bytes(&opened.unwrap()).unwrap();
    let mut entries = Vec::new();
    let mut offset = 0;
    loop {
        let request = fuse::Transfer {
            handle: opened.handle,
            offset,
            // The buffer has room for one or two entries.
            size: 64,
            ..Default::default()
        };
        let parts = [request.as_bytes()];
        let reply = share.send(Operation::ReadDirectory, fuse::ROOT, &parts);
        let reply = reply.unwrap();
        assert!(reply.len() <= 64);
        if reply.is_empty() {
            break;
        }
        let mut rest = &reply[..];
        while !rest.is_empty() {
            let (entry, after) = fuse::DirectoryEntry::read_from_prefix(rest).unwrap();
            let length = usize::try_from(entry.name_length).unwrap();
            let name = String::from_utf8(after[..length].to_vec()).unwrap();
            entries.push((name, entry.kind));
            offset = entry.next;
            rest = &after[length.next_multiple_of(8)..];
        }
    }
    entries.sort();
    let expected = [
        (".", 4),
        ("..", 4),
        ("a", 8),
        ("directory", 4),
        ("symbolic-link", 10),
    ];
    assert_eq!(
        entries,
        expected.map(|(name, kind)| (name.to_owned(), kind))
    );
}

#[test]
fn the_size_of_a_listing_is_limited() {
    let mut share = Share::new(Access::ReadWrite);
    // Each entry takes 280 bytes, so all of them take more than the limit.
    for number in 0..4000 {
        fs::write(share.path(&format!("{number:0255}")), "").unwrap();
    }
    let opened = share.send(Operation::OpenDirectory, fuse::ROOT, &[&[0; 8]]);
    let opened = fuse::Opened::read_from_bytes(&opened.unwrap()).unwrap();
    let header = RequestHeader {
        operation: number_of(Operation::ReadDirectory),
        node: fuse::ROOT,
        ..Default::default()
    };
    let request = fuse::Transfer {
        handle: opened.handle,
        size: u32::MAX,
        ..Default::default()
    };
    let request = [header.as_bytes(), request.as_bytes()].concat();
    let frame = share.server.answer(&request, 1 << 30, None);
    let headers = size_of::<crate::ReplyHeader>() + size_of::<fuse::ReplyHeader>();
    let size = frame.len() - headers;
    let limit = usize::try_from(crate::frame::MAX_CONTENT).unwrap();
    assert!((limit - 280..=limit).contains(&size), "{size}");
}

#[test]
fn invalid_requests_are_errors() {
    let mut share = Share::new(Access::ReadWrite);
    let (_, handle) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    // A request without a complete header has no number, and therefore no reply.
    let header = RequestHeader::default();
    for size in [0, size_of::<RequestHeader>() - 1] {
        let frame = share.server.answer(&header.as_bytes()[..size], 4096, None);
        let (header, payload) = crate::ReplyHeader::read_from_prefix(frame).unwrap();
        assert_eq!((header.size, payload.len()), (0, 0));
    }
    let seek = fuse::Seek {
        handle,
        origin: 0,
        ..Default::default()
    };
    let result = share.send(Operation::Seek, 0, &[seek.as_bytes()]);
    assert_eq!(result, Err(Errno::INVAL));
    let long = "a".repeat(256);
    let error = share.create(&long, OFlags::RDWR, 0o644).unwrap_err();
    assert_eq!(error, Errno::NAMETOOLONG);
    assert!(!share.path(&long[..255]).exists());
}

#[test]
fn a_transfer_without_content_succeeds() {
    let mut share = Share::new(Access::ReadWrite);
    let (_, handle) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    share.write(handle, 0, OFlags::empty(), b"content").unwrap();
    share.write(handle, 0, OFlags::empty(), b"").unwrap();
    let nothing = fuse::Transfer {
        handle,
        ..Default::default()
    };
    let reply = share.send(Operation::Read, 0, &[nothing.as_bytes()]);
    assert_eq!(reply.unwrap(), b"");
    let data = fuse::OpenFile {
        handle,
        flags: DATA_ONLY,
        padding: 0,
    };
    let parts = [data.as_bytes()];
    share.send(Operation::Synchronize, 0, &parts).unwrap();
    assert_eq!(share.read(handle).unwrap(), b"content");
}

#[test]
fn a_closed_file_has_no_handle() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, closed) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    let other = share.open(node, OFlags::RDONLY).unwrap();
    let request = fuse::OpenFile {
        handle: closed,
        ..Default::default()
    };
    share
        .send(Operation::Release, node, &[request.as_bytes()])
        .unwrap();
    assert_eq!(share.read(closed), Err(Errno::BADF));
    assert_eq!(share.read(other).unwrap(), b"");
}

#[test]
fn a_guest_finds_data_and_holes() {
    let mut share = Share::new(Access::ReadWrite);
    let (_, handle) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    fs::write(share.path("a"), [1; 5000]).unwrap();
    let mut seek = |origin, offset| {
        let request = fuse::Seek {
            handle,
            offset,
            origin,
            ..Default::default()
        };
        let reply = share.send(Operation::Seek, 0, &[request.as_bytes()])?;
        Ok(fuse::Position::read_from_bytes(&reply).unwrap().offset)
    };
    let [data, hole] = [3, 4];
    assert_eq!(seek(data, 7), Ok(7));
    // Every file ends with a hole.
    assert_eq!(seek(hole, 7), Ok(5000));
    assert_eq!(seek(data, 5000), Err(Errno::NXIO));
}

#[test]
fn a_guest_sees_the_size_of_the_file_system_of_the_host() {
    let mut share = Share::new(Access::ReadOnly);
    let reply = share.send(Operation::FileSystemStatus, fuse::ROOT, &[]);
    let reply = fuse::FileSystemStatus::read_from_bytes(&reply.unwrap()).unwrap();
    let host = fstatvfs(open(&share.directory)).unwrap();
    // The free space can change at any time.
    let sizes = [reply.blocks, reply.fragment_size.into()];
    assert_eq!(sizes, [host.f_blocks, host.f_frsize]);
    assert_eq!(u64::from(reply.name_length), host.f_namemax);
}

#[test]
fn a_guest_creates_a_symbolic_link() {
    let mut share = Share::new(Access::ReadWrite);
    let parts = [text("link"), text("../any where")];
    let parts = [&parts[0][..], &parts[1]];
    let entry = share.send(Operation::SymbolicLink, fuse::ROOT, &parts);
    let entry = fuse::Entry::read_from_bytes(&entry.unwrap()).unwrap();
    let target = share.send(Operation::ReadLink, entry.node, &[]);
    assert_eq!(target.unwrap(), b"../any where");
    let of_host = fs::read_link(share.path("link")).unwrap();
    assert_eq!(of_host, Path::new("../any where"));
    let again = share.send(Operation::SymbolicLink, fuse::ROOT, &parts);
    assert_eq!(again, Err(Errno::EXIST));
}

#[test]
fn a_guest_with_an_unknown_protocol_is_refused() {
    let mut share = Share::new(Access::ReadWrite);
    let mut initialize = |major, minor| {
        let request = fuse::Initialize {
            major,
            minor,
            ..Default::default()
        };
        let reply = share.send(Operation::Initialize, 0, &[request.as_bytes()]);
        reply.map(drop)
    };
    let (major, oldest) = (fuse::MAJOR, fuse::OLDEST_MINOR);
    assert_eq!(initialize(major, oldest), Ok(()));
    // The guest uses the older of the two minor versions.
    assert_eq!(initialize(major, u32::MAX), Ok(()));
    for (major, minor) in [
        (major, oldest - 1),
        (major - 1, oldest),
        (major + 1, oldest),
    ] {
        assert_eq!(initialize(major, minor), Err(Errno::PROTO));
    }
}

#[test]
fn a_file_of_another_type_gets_a_new_node() {
    let mut share = Share::new(Access::ReadWrite);
    symlink("a", share.path("a")).unwrap();
    let link = share.look_up(fuse::ROOT, "a").unwrap();
    // Many file systems reuse the inode number immediately.
    fs::remove_file(share.path("a")).unwrap();
    fs::write(share.path("a"), "content").unwrap();
    let file = share.look_up(fuse::ROOT, "a").unwrap();
    assert_ne!(file.node, link.node);
    let handle = share.open(file.node, OFlags::RDONLY).unwrap();
    assert_eq!(share.read(handle).unwrap(), b"content");
}

#[test]
fn a_removed_file_without_a_descriptor_is_stale() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, handle) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    share.unlink("a").unwrap();
    share.restore();
    let request = fuse::GetAttributes::default();
    let result = share.send(Operation::GetAttributes, node, &[request.as_bytes()]);
    assert_eq!(result, Err(Errno::STALE));
    assert_eq!(share.read(handle), Err(Errno::STALE));
}
