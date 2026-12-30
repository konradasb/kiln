//! Tests of extended attributes.

use rustix::fs::{XattrFlags, lgetxattr, llistxattr, lsetxattr};

use super::*;

/// The capabilities of a program: `cap_net_raw` in version 2 of the format.
const CAPABILITY: &[u8] = b"\x01\0\0\x02\0\x20\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

impl Share {
    /// Sets an extended attribute.
    fn set(&mut self, node: u64, name: &str, value: &[u8], flags: XattrFlags) -> Result<(), Errno> {
        let request = fuse::SetExtendedAttribute {
            size: u32::try_from(value.len()).unwrap(),
            flags: flags.bits(),
        };
        let parts = [request.as_bytes(), &text(name), value];
        self.send(Operation::SetExtendedAttribute, node, &parts)
            .map(drop)
    }

    /// Returns the value of an extended attribute, and checks its size.
    fn get(&mut self, node: u64, name: &str) -> Result<Vec<u8>, Errno> {
        let mut get = |size| {
            let request = fuse::ExtendedAttributeSize { size, padding: 0 };
            let parts = [request.as_bytes(), &text(name)];
            self.send(Operation::GetExtendedAttribute, node, &parts)
        };
        let size = fuse::ExtendedAttributeSize::read_from_bytes(&get(0)?).unwrap();
        if size.size > 1 {
            assert_eq!(get(size.size - 1), Err(Errno::RANGE));
        }
        get(size.size.max(1))
    }

    /// Returns the names of all extended attributes, and checks the size of the list.
    fn names(&mut self, node: u64) -> Vec<String> {
        let mut list = |size| {
            let request = fuse::ExtendedAttributeSize { size, padding: 0 };
            let parts = [request.as_bytes()];
            self.send(Operation::ListExtendedAttributes, node, &parts)
        };
        let size = fuse::ExtendedAttributeSize::read_from_bytes(&list(0).unwrap()).unwrap();
        if size.size > 1 {
            assert_eq!(list(size.size - 1), Err(Errno::RANGE));
        }
        let names = String::from_utf8(list(size.size.max(1)).unwrap()).unwrap();
        let mut names: Vec<_> = names.split_terminator('\0').map(str::to_owned).collect();
        names.sort();
        names
    }
}

/// A change of a file by the guest.
type Change<'a> = &'a dyn Fn(&mut Share) -> Result<(), Errno>;

/// Returns the names of the extended attributes of a host file.
fn names_on_host(path: &Path) -> Vec<String> {
    let mut names = [0; 1024];
    let size = llistxattr(path, &mut names).unwrap();
    let names = String::from_utf8(names[..size].to_vec()).unwrap();
    let mut names: Vec<_> = names.split_terminator('\0').map(str::to_owned).collect();
    names.sort();
    names
}

#[test]
fn a_file_has_extended_attributes() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, _) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    for node in [node, fuse::ROOT] {
        assert_eq!(share.get(node, "user.a"), Err(Errno::NODATA));
        share
            .set(node, "user.a", b"one", XattrFlags::CREATE)
            .unwrap();
        let error = share.set(node, "user.a", b"two", XattrFlags::CREATE);
        assert_eq!(error, Err(Errno::EXIST));
        let error = share.set(node, "user.b", b"two", XattrFlags::REPLACE);
        assert_eq!(error, Err(Errno::NODATA));
        share
            .set(node, "user.empty", b"", XattrFlags::empty())
            .unwrap();
        assert_eq!(share.get(node, "user.a").unwrap(), b"one");
        assert_eq!(share.get(node, "user.empty").unwrap(), b"");
        assert_eq!(share.names(node), ["user.a", "user.empty"]);
        let parts = [&text("user.a")[..]];
        share
            .send(Operation::RemoveExtendedAttribute, node, &parts)
            .unwrap();
        assert_eq!(share.names(node), ["user.empty"]);
    }
}

#[test]
fn attributes_with_a_meaning_on_the_host_do_not_reach_it() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, _) = share.create("a", OFlags::RDWR, 0o755).unwrap();
    let path = share.path("a");
    let names = [
        "security.capability",
        "trusted.overlay.opaque",
        "user.kiln.security.capability",
    ];
    for (number, name) in (0..).zip(names) {
        share
            .set(node, name, &[number], XattrFlags::empty())
            .unwrap();
    }
    for (number, name) in (0..).zip(names) {
        assert_eq!(share.get(node, name).unwrap(), [number]);
    }
    assert_eq!(
        names_on_host(&path),
        [
            "user.kiln.security.capability",
            "user.kiln.trusted.overlay.opaque",
            "user.kiln.user.kiln.security.capability",
        ]
    );
    // The requests of the tests come from an unprivileged user of the guest.
    assert_eq!(
        share.names(node),
        ["security.capability", "user.kiln.security.capability"]
    );
    let error = share.set(node, "system.posix_acl_access", b"", XattrFlags::empty());
    assert_eq!(error, Err(Errno::OPNOTSUPP));
}

#[test]
fn attributes_of_the_host_are_hidden() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, _) = share.create("a", OFlags::RDWR, 0o755).unwrap();
    let path = share.path("a");
    lsetxattr(&path, "user.host", b"visible", XattrFlags::empty()).unwrap();
    assert_eq!(share.get(node, "user.host").unwrap(), b"visible");
    if geteuid().is_root() {
        let name = "security.capability";
        lsetxattr(&path, name, CAPABILITY, XattrFlags::empty()).unwrap();
        assert_eq!(share.names(node), ["user.host"]);
        assert_eq!(share.get(node, name), Err(Errno::NODATA));
        assert_eq!(lgetxattr(&path, name, &mut [0; 64]), Ok(CAPABILITY.len()));
    }
}

#[test]
fn a_change_of_a_program_removes_its_capabilities() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, handle) = share.create("a", OFlags::RDWR, 0o755).unwrap();
    let set_size = |share: &mut Share| {
        let request = fuse::SetAttributes {
            valid: fuse::set::SIZE,
            size: 1,
            ..Default::default()
        };
        let parts = [request.as_bytes()];
        share.send(Operation::SetAttributes, node, &parts).map(drop)
    };
    let set_owner = |share: &mut Share| {
        let request = fuse::SetAttributes {
            valid: fuse::set::GROUP_ID,
            group_id: getegid().as_raw(),
            ..Default::default()
        };
        let parts = [request.as_bytes()];
        share.send(Operation::SetAttributes, node, &parts).map(drop)
    };
    let changes: [Change<'_>; 4] = [
        &|share| share.write(handle, 0, OFlags::empty(), b"new"),
        &|share| share.open(node, OFlags::WRONLY | OFlags::TRUNC).map(drop),
        &set_size,
        &set_owner,
    ];
    let name = "security.capability";
    for change in changes {
        share
            .set(node, name, CAPABILITY, XattrFlags::empty())
            .unwrap();
        share.set(node, "user.a", b"", XattrFlags::empty()).unwrap();
        change(&mut share).unwrap();
        assert_eq!(share.names(node), ["user.a"]);
    }
}

#[test]
fn a_refused_change_of_a_program_keeps_its_capabilities() {
    let mut share = Share::new(Access::ReadWrite);
    let (node, _) = share.create("a", OFlags::RDWR, 0o755).unwrap();
    let handle = share.open(node, OFlags::RDONLY).unwrap();
    let allocate = |share: &mut Share| {
        let request = fuse::Allocate {
            handle,
            size: 1,
            ..Default::default()
        };
        let parts = [request.as_bytes()];
        share.send(Operation::Allocate, node, &parts).map(drop)
    };
    let set_size = |share: &mut Share| {
        let request = fuse::SetAttributes {
            valid: fuse::set::SIZE | fuse::set::HANDLE,
            handle,
            size: 1,
            ..Default::default()
        };
        let parts = [request.as_bytes()];
        share.send(Operation::SetAttributes, node, &parts).map(drop)
    };
    let changes: [Change<'_>; 3] = [
        &|share| share.write(handle, 0, OFlags::empty(), b"new"),
        &allocate,
        &set_size,
    ];
    let name = "security.capability";
    share
        .set(node, name, CAPABILITY, XattrFlags::empty())
        .unwrap();
    for change in changes {
        assert_eq!(change(&mut share), Err(Errno::BADF));
        assert_eq!(share.get(node, name).unwrap(), CAPABILITY);
    }
    assert_eq!(fs::read(share.path("a")).unwrap(), b"");
}

#[test]
fn only_files_and_directories_have_extended_attributes() {
    let mut share = Share::new(Access::ReadWrite);
    symlink("a", share.path("link")).unwrap();
    let node = share.look_up(fuse::ROOT, "link").unwrap().node;
    assert_eq!(share.names(node), Vec::<String>::new());
    let name = "trusted.overlay.origin";
    assert_eq!(share.get(node, name), Err(Errno::NODATA));
    // An overlay file system expects this error.
    let error = share.set(node, name, b"", XattrFlags::empty());
    assert_eq!(error, Err(Errno::PERM));

    // An open file without a name has them too.
    let (node, _handle) = share.create("a", OFlags::RDWR, 0o644).unwrap();
    share.unlink("a").unwrap();
    share
        .set(node, "user.a", b"1", XattrFlags::empty())
        .unwrap();
    assert_eq!(share.get(node, "user.a").unwrap(), b"1");
}

#[test]
fn a_read_only_directory_keeps_its_extended_attributes() {
    let mut share = Share::new(Access::ReadOnly);
    fs::write(share.path("a"), "").unwrap();
    lsetxattr(share.path("a"), "user.a", b"1", XattrFlags::empty()).unwrap();
    let node = share.look_up(fuse::ROOT, "a").unwrap().node;
    assert_eq!(share.get(node, "user.a").unwrap(), b"1");
    let error = share.set(node, "user.a", b"2", XattrFlags::empty());
    assert_eq!(error, Err(Errno::ROFS));
    let parts = [&text("user.a")[..]];
    let error = share.send(Operation::RemoveExtendedAttribute, node, &parts);
    assert_eq!(error, Err(Errno::ROFS));
}

#[test]
fn a_directory_without_the_option_has_no_extended_attributes() {
    let mut share = Share::new(Access::ReadOnly);
    share.server.extended_attributes = ExtendedAttributes::Unsupported;
    // The guest sends no further requests after this error.
    assert_eq!(share.get(fuse::ROOT, "user.a"), Err(Errno::NOSYS));
    let error = share.set(fuse::ROOT, "user.a", b"1", XattrFlags::empty());
    assert_eq!(error, Err(Errno::NOSYS));
    for (extended_attributes, expected) in [
        (ExtendedAttributes::Unsupported, 0),
        (
            ExtendedAttributes::Supported,
            fuse::capabilities::HANDLE_KILL_PRIVILEGES,
        ),
    ] {
        share.server.extended_attributes = extended_attributes;
        let request = fuse::Initialize {
            major: fuse::MAJOR,
            minor: fuse::MINOR,
            capabilities: u32::MAX,
            ..Default::default()
        };
        let parts = [request.as_bytes()];
        let reply = share.send(Operation::Initialize, 0, &parts).unwrap();
        let reply = fuse::Initialized::read_from_bytes(&reply).unwrap();
        let bit = reply.capabilities & fuse::capabilities::HANDLE_KILL_PRIVILEGES;
        assert_eq!(bit, expected);
    }
}
