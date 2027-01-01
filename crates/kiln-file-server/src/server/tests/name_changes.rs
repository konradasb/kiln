//! Arbitrary changes of names between restores, compared with a model of the directory.

use std::collections::BTreeMap;

use proptest::collection::vec;
use proptest::prelude::*;

use super::*;

/// The names of all files.
const NAMES: [&str; 4] = ["a", "b", "c", "d"];

/// An action of the guest or the host. The numbers are indices into [`NAMES`].
#[derive(Clone, Copy, Debug)]
enum Step {
    /// The guest creates a file, and keeps it open.
    Create(usize),
    /// The guest looks up a name.
    LookUp(usize),
    /// The guest renames a file, and replaces the file with the new name.
    Rename(usize, usize),
    /// The guest exchanges two names.
    Exchange(usize, usize),
    /// The guest creates a hard link.
    Link(usize, usize),
    /// The guest removes a name.
    Remove(usize),
    /// The host removes a name.
    RemoveOnHost(usize),
    /// The guest reads from the open file with this index.
    Read(usize),
    /// A restored server replaces the server.
    Restore,
}

/// Returns arbitrary steps.
fn steps() -> impl Strategy<Value = Vec<Step>> {
    let name = 0..NAMES.len();
    let names = (name.clone(), name.clone());
    let step = prop_oneof![
        3 => name.clone().prop_map(Step::Create),
        1 => name.clone().prop_map(Step::LookUp),
        3 => names.clone().prop_map(|(old, new)| Step::Rename(old, new)),
        1 => names.clone().prop_map(|(one, other)| Step::Exchange(one, other)),
        1 => names.prop_map(|(old, new)| Step::Link(old, new)),
        2 => name.clone().prop_map(Step::Remove),
        1 => name.prop_map(Step::RemoveOnHost),
        1 => (0_usize..8).prop_map(Step::Read),
        2 => Just(Step::Restore),
    ];
    vec(step, 1..30)
}

/// A file that the guest has open.
struct OpenFile {
    /// The handle.
    handle: u64,
    /// Whether the file has lost a name. A server that is restored later may be unable to open it.
    has_lost_name: bool,
    /// Whether the server may be unable to open the file.
    may_be_stale: bool,
}

/// The expected state of the directory.
#[derive(Default)]
struct Model {
    /// The file of each name, as an index into `files`.
    names: BTreeMap<usize, usize>,
    /// All files. The content of each is its index.
    files: Vec<OpenFile>,
}

impl Model {
    /// Removes a name.
    fn remove(&mut self, name: usize) {
        if let Some(file) = self.names.remove(&name) {
            self.files[file].has_lost_name = true;
        }
    }

    /// Checks that an open file has its own content, or cannot be opened for a valid reason.
    fn check(&self, share: &mut Share, index: usize) {
        let file = &self.files[index];
        match share.read(file.handle) {
            Ok(content) => assert_eq!(content, [u8::try_from(index).unwrap()]),
            Err(error) => assert!(error == Errno::STALE && file.may_be_stale, "{error}"),
        }
    }

    /// Executes a step on both sides.
    fn execute(&mut self, share: &mut Share, step: Step) {
        let exists = |name| self.names.contains_key(&name);
        match step {
            Step::Create(name) if !exists(name) => {
                let created = share.create(NAMES[name], OFlags::RDWR, 0o644);
                let (_, handle) = created.unwrap();
                let content = [u8::try_from(self.files.len()).unwrap()];
                share.write(handle, 0, OFlags::empty(), &content).unwrap();
                self.names.insert(name, self.files.len());
                self.files.push(OpenFile {
                    handle,
                    has_lost_name: false,
                    may_be_stale: false,
                });
            }
            Step::LookUp(name) => {
                let found = share.look_up(fuse::ROOT, NAMES[name]);
                assert_eq!(found.is_ok(), exists(name));
            }
            Step::Rename(old, new) if exists(old) => {
                share.rename(NAMES[old], fuse::ROOT, NAMES[new]).unwrap();
                // A rename between two hard links of one file changes nothing.
                if self.names[&old] != *self.names.get(&new).unwrap_or(&usize::MAX) {
                    self.remove(new);
                    let file = self.names.remove(&old).unwrap();
                    self.names.insert(new, file);
                }
            }
            Step::Exchange(one, other) if exists(one) && exists(other) => {
                share
                    .rename_with(NAMES[one], NAMES[other], EXCHANGE)
                    .unwrap();
                let (first, second) = (self.names[&one], self.names[&other]);
                self.names.extend([(one, second), (other, first)]);
            }
            Step::Link(old, new) if exists(old) && !exists(new) => {
                let node = share.look_up(fuse::ROOT, NAMES[old]).unwrap().node;
                share.link(node, NAMES[new]).unwrap();
                self.names.insert(new, self.names[&old]);
            }
            Step::Remove(name) if exists(name) => {
                share.unlink(NAMES[name]).unwrap();
                self.remove(name);
            }
            Step::RemoveOnHost(name) if exists(name) => {
                fs::remove_file(share.path(NAMES[name])).unwrap();
                self.files[self.names[&name]].may_be_stale = true;
                self.remove(name);
            }
            Step::Read(index) if index < self.files.len() => self.check(share, index),
            Step::Restore => {
                share.restore();
                for file in &mut self.files {
                    file.may_be_stale |= file.has_lost_name;
                }
            }
            // The step is impossible in this state.
            _ => {}
        }
    }
}

proptest! {
    #[test]
    fn an_open_file_never_becomes_another_one(steps in steps()) {
        let mut share = Share::new(Access::ReadWrite);
        let mut model = Model::default();
        for step in steps {
            model.execute(&mut share, step);
        }
        for index in 0..model.files.len() {
            model.check(&mut share, index);
        }
    }
}

/// The restored server knows two nodes with the name `d`: the open file, and one that lost this
/// name on the host before the snapshot.
#[test]
fn an_open_file_with_the_name_of_a_lost_one_can_be_changed() {
    let replace = Step::Rename(0, 3);
    for last in [
        replace,
        Step::Remove(3),
        Step::Rename(3, 1),
        Step::Exchange(3, 0),
    ] {
        let mut share = Share::new(Access::ReadWrite);
        let mut model = Model::default();
        for step in [
            Step::Create(3),
            Step::Link(3, 0),
            Step::Restore,
            Step::LookUp(3),
            Step::RemoveOnHost(3),
            Step::Create(3),
            Step::Restore,
            last,
        ] {
            model.execute(&mut share, step);
        }
        for index in 0..model.files.len() {
            model.check(&mut share, index);
        }
    }
}

/// Returns a share whose server keeps at most eight references to files.
fn share_with_few_references() -> Share {
    let mut share = Share::new(Access::ReadWrite);
    let limits = Privileges {
        max_descriptors: 8,
        ..privileges()
    };
    let directory = open(&share.directory);
    let attributes = ExtendedAttributes::Supported;
    share.server = Server::new(directory, Access::ReadWrite, attributes, limits);
    share
}

/// Lets the guest look up and remove more directories than the server can have references, and
/// returns their nodes.
fn look_up_and_remove_directories(share: &mut Share) -> Vec<u64> {
    let names = (0..40).map(|index| format!("directory-{index}"));
    let nodes = names.map(|name| {
        fs::create_dir(share.path(&name)).unwrap();
        let node = share.look_up(fuse::ROOT, &name).unwrap().node;
        share
            .send(Operation::RemoveDirectory, fuse::ROOT, &[&text(&name)])
            .unwrap();
        node
    });
    nodes.collect()
}

/// The server needs its last descriptors for its own requests.
#[test]
fn removed_files_have_a_limit_of_references() {
    let mut share = share_with_few_references();
    let nodes = look_up_and_remove_directories(&mut share);
    // The shared directory has a descriptor too.
    assert!(share.server.descriptors().len() <= 9);
    let last = nodes[nodes.len() - 1];
    assert!(share.server.nodes.reference(last).is_ok());
    let first = share.server.nodes.reference(nodes[0]);
    assert_eq!(first.unwrap_err(), Errno::STALE);
}

/// The host can use the inode number of a removed file again. Here, a hard link that the server does
/// not know stands for the new file, because it has the same inode number on every file system.
#[test]
fn a_lost_file_does_not_become_another_one_with_its_inode_number() {
    let mut share = share_with_few_references();
    fs::write(share.path("lost"), "").unwrap();
    fs::hard_link(share.path("lost"), share.path("new")).unwrap();
    let lost = share.look_up(fuse::ROOT, "lost").unwrap().node;
    share.unlink("lost").unwrap();
    look_up_and_remove_directories(&mut share);
    assert_eq!(
        share.server.nodes.reference(lost).unwrap_err(),
        Errno::STALE
    );

    let new = share.look_up(fuse::ROOT, "new").unwrap().node;
    assert_ne!(new, lost);
    assert!(share.server.nodes.reference(new).is_ok());
    assert_eq!(
        share.server.nodes.reference(lost).unwrap_err(),
        Errno::STALE
    );
}
