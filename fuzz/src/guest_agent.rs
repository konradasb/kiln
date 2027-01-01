//! The messages of a guest agent, which is an untrusted program in the guest.

mod wire;

use std::fs;

use arbitrary::Arbitrary;
use kiln_agent_protocol::{Entry, EntryKind};
use kiln_file_copy::Destination;
use kiln_test_files::TestDirectory;

use wire::{Damage, WireMessage};

/// Names that lead to another directory, or almost do. The fuzzer generates all other names.
const NAMES: [&str; 8] = ["a", "b", "..", ".", "", "/", "../outside", "a/b"];

/// Targets of symbolic links.
const TARGETS: [&str; 5] = ["..", "../outside", "a", "/", "."];

/// A message of the guest during a copy.
#[derive(Arbitrary, Debug)]
enum Message<'data> {
    /// A file, directory or symbolic link.
    Entry(Vec<Name<'data>>, Kind),
    /// Content for the last file.
    Content(&'data [u8]),
}

/// A component of the path of an entry.
#[derive(Arbitrary, Debug)]
enum Name<'data> {
    /// A name from the list.
    Known(u8),
    /// An arbitrary name.
    Other(&'data str),
}

/// The type of an entry.
#[derive(Arbitrary, Debug)]
enum Kind {
    /// A file.
    File,
    /// A directory.
    Directory,
    /// A symbolic link with a target from the list.
    Link(u8),
}

/// The input from a guest.
#[derive(Arbitrary, Debug)]
struct Input<'data> {
    /// The messages of a copy.
    messages: Vec<Message<'data>>,
    /// The messages on a connection.
    connection: Vec<WireMessage<'data>>,
    /// A change of these messages.
    damage: Option<Damage>,
    /// The maximum number of bytes that arrive at once.
    bytes_at_once: u8,
}

/// Reads arbitrary messages as both sides, and copies arbitrary files from a guest. The
/// copy changes nothing outside its directory, regardless of the file names.
pub fn guest_agent(data: &[u8]) {
    let Some(input) = crate::input::<Input<'_>>(data) else {
        return;
    };
    wire::check(&input.connection, input.damage, input.bytes_at_once);

    let directory = TestDirectory::new("fuzz");
    let (inside, outside) = (directory.join("inside"), directory.join("outside"));
    fs::create_dir(&inside).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("a"), "kept").unwrap();
    let mut destination = Destination::new(&inside, "copy").unwrap();
    for message in &input.messages {
        // A real client stops the copy after an error. This target continues with the next message.
        let _ = match message {
            Message::Entry(names, kind) => destination.add(&entry(names, kind)),
            Message::Content(content) => destination.write(content),
        };
    }
    drop(destination);
    let names = |path| {
        let children = fs::read_dir(path).unwrap();
        let mut names: Vec<_> = children.map(|child| child.unwrap().file_name()).collect();
        names.sort();
        names
    };
    assert!(names(&inside).iter().all(|name| name == "copy"));
    assert_eq!(names(&outside), ["a"]);
    assert_eq!(fs::read(outside.join("a")).unwrap(), b"kept");
    assert_eq!(names(&directory.join("")), ["inside", "outside"]);
}

/// Returns the message of the guest for an entry.
fn entry(names: &[Name<'_>], kind: &Kind) -> Entry {
    let pick = |from: &[&str], number: u8| from[usize::from(number) % from.len()].to_owned();
    let path = names.iter().map(|name| match name {
        Name::Known(number) => pick(&NAMES, *number),
        Name::Other(name) => (*name).to_owned(),
    });
    Entry {
        path: path.collect(),
        kind: match kind {
            Kind::File => EntryKind::File,
            Kind::Directory => EntryKind::Directory,
            Kind::Link(number) => EntryKind::Link {
                target: pick(&TARGETS, *number),
            },
        },
        mode: 0o777,
    }
}
