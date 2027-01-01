use std::fs::{self, File};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use kiln_agent_protocol::{Entry, EntryKind};
use kiln_test_files::TestDirectory;
use proptest::prelude::*;
use rustix::fs::{AtFlags, CWD};

use super::source::Source;
use super::*;

/// A directory that is removed on drop.
struct Scratch(TestDirectory);

impl Scratch {
    fn new(name: &str) -> Self {
        Self(TestDirectory::new(name))
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

fn copy(from: &Path, to: &Path, name: &str) -> Result<(), CopyError> {
    let mut destination = Destination::new(to, name)?;
    send(from, |piece| match piece {
        Piece::Entry(entry) => destination.add(&entry),
        Piece::Content(bytes) => destination.write(bytes),
    })?;
    destination.finish()
}

fn entry(path: &[&str], kind: EntryKind) -> Entry {
    Entry {
        path: path.iter().map(|name| (*name).to_owned()).collect(),
        kind,
        mode: 0o644,
    }
}

fn link(target: &Path) -> EntryKind {
    EntryKind::Link {
        target: target.to_str().unwrap().to_owned(),
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_copy_without_a_file_is_an_error() {
    let scratch = Scratch::new("nothing");
    let destination = Destination::new(&scratch.at("copy"), "").unwrap();
    let error = destination.finish().unwrap_err();
    assert!(matches!(error, CopyError::NothingSent(_)), "{error}");
}

#[test]
fn a_tree_arrives_as_it_was() {
    let scratch = Scratch::new("tree");
    let from = scratch.at("from");
    fs::create_dir_all(from.join("a/b")).unwrap();
    fs::create_dir(from.join("empty")).unwrap();
    let large: Vec<u8> = (0..=250).cycle().take(200_000).collect();
    fs::write(from.join("a/large"), &large).unwrap();
    fs::write(from.join("a/b/script"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(from.join("a/b/script"), fs::Permissions::from_mode(0o700)).unwrap();
    File::create(from.join("nothing")).unwrap();
    symlink("a/large", from.join("link")).unwrap();

    let to = scratch.at("to");
    copy(&from, &to, "from").unwrap();
    assert_eq!(fs::read(to.join("a/large")).unwrap(), large);
    assert_eq!(mode(&to.join("a/b/script")), 0o700);
    assert_eq!(fs::read(to.join("nothing")).unwrap(), b"");
    assert!(to.join("empty").is_dir());
    let target = fs::read_link(to.join("link")).unwrap();
    assert_eq!(target, Path::new("a/large"));

    // A second copy is created inside the existing directory.
    copy(&from, &to, "from").unwrap();
    assert_eq!(fs::read(to.join("from/a/large")).unwrap(), large);
}

#[test]
fn the_size_of_a_copy_is_limited() {
    let scratch = Scratch::new("limit");
    let destination = |name: &str, bytes| {
        let destination = Destination::new(&scratch.at(name), name).unwrap();
        destination.with_max_size(ByteSize::from_bytes(bytes))
    };
    let mut file = destination("file", 10);
    file.add(&entry(&[], EntryKind::File)).unwrap();
    file.write(b"12345").unwrap();
    file.write(b"67890").unwrap();
    let error = file.write(b"1").unwrap_err();
    assert!(matches!(error, CopyError::TooLarge { max_size } if max_size.as_u64() == 10));
    assert_eq!(fs::read(scratch.at("file")).unwrap(), b"1234567890");

    // Empty files count too, also if each replaces the previous one.
    let mut tree = destination("tree", 3 * 4096);
    tree.add(&entry(&[], EntryKind::Directory)).unwrap();
    for _ in 0..3 {
        tree.add(&entry(&["empty"], EntryKind::File)).unwrap();
    }
    let error = tree.add(&entry(&["another"], EntryKind::File)).unwrap_err();
    assert!(matches!(error, CopyError::TooLarge { .. }), "{error}");
    assert!(!scratch.at("tree/another").exists());
}

#[test]
fn a_file_replaces_a_file_and_no_directory() {
    let scratch = Scratch::new("replace");
    let (from, other) = (scratch.at("from"), scratch.at("other"));
    fs::write(&from, "new").unwrap();
    fs::write(&other, "old").unwrap();
    symlink(&other, scratch.at("link")).unwrap();
    copy(&from, &scratch.at("link"), "from").unwrap();
    assert_eq!(fs::read_to_string(scratch.at("link")).unwrap(), "new");
    assert_eq!(fs::read_to_string(&other).unwrap(), "old");

    fs::create_dir_all(scratch.at("directory/from")).unwrap();
    let error = copy(&from, &scratch.at("directory"), "from").unwrap_err();
    assert!(matches!(error, CopyError::IsDirectory(_)), "{error}");
}

/// The guest agent sends as root, and another user can change the files during the copy.
#[test]
fn a_replaced_directory_does_not_lead_out_of_the_copy() {
    let scratch = Scratch::new("replaced");
    let (from, private) = (scratch.at("from"), scratch.at("private"));
    for directory in [&from.join("sub"), &private] {
        fs::create_dir_all(directory).unwrap();
    }
    for name in ["one", "other"] {
        fs::write(from.join("sub").join(name), "public").unwrap();
        fs::write(private.join(name), "private").unwrap();
    }
    // The replacement comes after the directory has been sent, or after its first file.
    for moment in [2, 3] {
        let (mut entries, mut content) = (0, Vec::new());
        let sent = send(&from, |piece| {
            match piece {
                Piece::Entry(_) => entries += 1,
                Piece::Content(bytes) => content.extend_from_slice(bytes),
            }
            if entries == moment && !scratch.at("moved").exists() {
                fs::rename(from.join("sub"), scratch.at("moved")).unwrap();
                symlink(&private, from.join("sub")).unwrap();
            }
            Ok::<_, CopyError>(())
        });
        sent.unwrap();
        assert_eq!((entries, &*content), (4, &b"publicpublic"[..]));
        fs::remove_file(from.join("sub")).unwrap();
        fs::rename(scratch.at("moved"), from.join("sub")).unwrap();
    }
}

#[test]
fn only_the_copied_path_itself_can_be_a_link() {
    let scratch = Scratch::new("links");
    let (file, link) = (scratch.at("file"), scratch.at("link"));
    fs::write(&file, "content").unwrap();
    symlink("file", &link).unwrap();
    let open = |links| Source::open(CWD, &link, &link, links).unwrap();
    assert!(matches!(open(AtFlags::empty()), Source::File(..)));
    let target = open(AtFlags::SYMLINK_NOFOLLOW);
    assert!(matches!(&target, Source::Link(target) if target == "file"));
    copy(&link, &scratch.at("copy"), "link").unwrap();
    assert_eq!(fs::read(scratch.at("copy")).unwrap(), b"content");
}

#[test]
fn nothing_goes_through_a_link_that_came_with_it() {
    let scratch = Scratch::new("through");
    let outside = scratch.at("outside");
    fs::create_dir(&outside).unwrap();
    let mut destination = Destination::new(&scratch.at("to"), "x").unwrap();
    destination.add(&entry(&[], EntryKind::Directory)).unwrap();
    destination.add(&entry(&["out"], link(&outside))).unwrap();
    let through = entry(&["out", "file"], EntryKind::File);
    let error = destination.add(&through).unwrap_err();
    let path = scratch.at("to/out").display().to_string();
    assert!(error.to_string().contains(&path), "{error}");
    // A directory does not replace the link either.
    destination
        .add(&entry(&["out"], EntryKind::Directory))
        .unwrap_err();
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);

    // The copy itself cannot be a link, which the next copy to the same path would follow.
    let first = scratch.at("first");
    let mut destination = Destination::new(&first, "x").unwrap();
    let error = destination.add(&entry(&[], link(&outside))).unwrap_err();
    assert!(matches!(error, CopyError::LinkAsCopy(_)), "{error}");
    fs::symlink_metadata(&first).unwrap_err();
    let mut destination = Destination::new(&first, "x").unwrap();
    destination.add(&entry(&[], EntryKind::File)).unwrap();
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn content_belongs_to_a_file() {
    let scratch = Scratch::new("stray");
    let mut destination = Destination::new(&scratch.at("to"), "x").unwrap();
    assert!(matches!(
        destination.write(b"x"),
        Err(CopyError::StrayContent)
    ));
    destination.add(&entry(&[], EntryKind::Directory)).unwrap();
    destination.write(b"x").unwrap_err();
}

#[test]
fn a_socket_has_nothing_to_copy() {
    let scratch = Scratch::new("socket");
    fs::create_dir(scratch.at("from")).unwrap();
    let _socket = UnixListener::bind(scratch.at("from/socket")).unwrap();
    let error = copy(&scratch.at("from"), &scratch.at("to"), "x").unwrap_err();
    assert!(matches!(error, CopyError::NothingToCopy(_)), "{error}");
}

#[test]
fn a_file_name_cannot_control_a_terminal() {
    let scratch = Scratch::new("terminal");
    let name = "a\u{1b}[2J\u{9b}\n";
    fs::create_dir(scratch.at(name)).unwrap();
    let mut destination = Destination::new(&scratch.0, "x").unwrap();
    destination.add(&entry(&[], EntryKind::Directory)).unwrap();
    destination
        .add(&entry(&[name], EntryKind::Directory))
        .unwrap();
    let in_the_way = destination.add(&entry(&[name], EntryKind::File));
    let missing = destination.add(&entry(&[name, name, "b"], EntryKind::File));
    let nothing = Destination::new(&scratch.at(&format!("{name}/c")), "x");
    let nothing = nothing.unwrap().finish();
    for result in [in_the_way, missing, nothing] {
        let error = result.unwrap_err().to_string();
        assert!(!error.contains(char::is_control), "{error:?}");
        assert!(error.contains("a\u{fffd}[2J"), "{error:?}");
    }
}

#[test]
fn a_copy_needs_a_place() {
    let scratch = Scratch::new("place");
    Destination::new(&scratch.at("missing/to"), "x").unwrap_err();
    for name in [".", "..", "a/b", "/", "a\0"] {
        let error = Destination::new(&scratch.0, name).unwrap_err();
        assert!(matches!(error, CopyError::InvalidName(_)), "{error}");
    }
    // The path is that of the copy itself.
    let error = Destination::new(&scratch.0, "").unwrap_err();
    assert!(matches!(error, CopyError::IsDirectory(_)), "{error}");
    let mut destination = Destination::new(&scratch.at("file"), "").unwrap();
    destination.add(&entry(&[], EntryKind::File)).unwrap();
    assert!(scratch.at("file").is_file());
}

proptest! {
    #[test]
    fn no_name_leads_out(names in proptest::collection::vec("[./a\0]{0,3}", 0..4)) {
        let scratch = Scratch::new("names");
        let inside = scratch.at("inside");
        fs::create_dir(&inside).unwrap();
        let mut destination = Destination::new(&inside, "x").unwrap();
        destination.add(&entry(&[], EntryKind::Directory)).unwrap();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let _ = destination.add(&entry(&names, EntryKind::File));
        prop_assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);
        prop_assert_eq!(fs::read_dir(&inside).unwrap().count(), 1);
    }
}
