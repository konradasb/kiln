//! The table of nodes in a snapshot.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;

use kiln_units::HexBytes;
use rustix::fs::{AtFlags, FileType, statat};
use rustix::io::Errno;

use super::{Inode, MAX_NODES, Node, Nodes, stale_if_missing};
use crate::fuse::ROOT;
use crate::saved::{SavedIdentity, SavedNode};
use crate::server::names::check_name;
use crate::system::{identity_at, identity_of_directory, mode_for_guest, mode_from_guest};

/// The size of a saved node without its values, in bytes of JSON.
const FIXED_BYTES: usize = r#"{"id":,"parent":,"name":"","kind":,"lookups":},"#.len();

/// The order in which nodes are saved, for a guest with too many of them.
const PRIORITIES: [Priority; 3] = [Priority::InUse, Priority::Directory, Priority::Other];

/// The importance of a node for a restored guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Priority {
    /// The guest has the file open, or a file below the directory.
    InUse,
    /// A directory. It can be the current directory of a process.
    Directory,
    /// Another file. Linux looks it up again if the server does not know its node.
    Other,
}

impl Nodes {
    /// Returns the saved form of the nodes, and the next node number. `open` contains the nodes
    /// that the guest has open.
    ///
    /// The state does not contain nodes that no name refers to. The host may have removed the name
    /// of an open file or given it to another file. The names of open files are therefore checked
    /// now, and an open file that has only its previous name left is saved with it. The state
    /// contains the identities of these files, so that a restored server detects later changes.
    ///
    /// The nodes have a maximum size in bytes of JSON, because a guest can look up a million files
    /// with long names. The nodes above it are omitted, the least important ones first.
    pub(in crate::server) fn save(
        &mut self,
        max_bytes: usize,
        open: impl Iterator<Item = u64>,
    ) -> (Vec<SavedNode>, u64) {
        let mut unexamined = self.with_ancestors(open);
        let mut in_use = BTreeSet::new();
        let mut lost = BTreeSet::new();
        let mut identities = BTreeMap::new();
        while let Some(id) = unexamined.pop_first() {
            if !in_use.insert(id) {
                continue;
            }
            let mut name = self.examine_name(id);
            if matches!(name, NameOnHost::Lost) && self.takes_other_name(id) {
                name = self.examine_name(id);
                // The directories of this name may be other ones.
                unexamined.extend(self.with_ancestors([id].into_iter()));
            }
            match name {
                NameOnHost::Lost => drop(lost.insert(id)),
                NameOnHost::Kept(identity) => drop(identities.insert(id, identity)),
            }
        }
        let mut free = max_bytes;
        let mut saved = Vec::new();
        let mut omitted: usize = 0;
        for priority in PRIORITIES {
            for (id, node) in &self.by_number {
                let is_next = priority == priority_of(*id, node, &in_use);
                if !is_next || node.is_unlinked || lost.contains(id) {
                    continue;
                }
                let node = SavedNode {
                    id: *id,
                    parent: node.parent,
                    name: HexBytes::from(node.name.to_bytes()),
                    kind: mode_for_guest(node.kind.as_raw_mode()),
                    lookups: node.lookups,
                    identity: identities.get(id).copied().flatten(),
                };
                if let Some(rest) = free.checked_sub(size_of_saved(&node)) {
                    free = rest;
                    saved.push(node);
                } else {
                    omitted = omitted.saturating_add(1);
                }
            }
        }
        if omitted > 0 {
            log::debug!("the state omits {omitted} files, which the guest has to look up again");
        }
        (saved, self.next_node)
    }

    /// Returns the identity of the shared directory.
    pub(in crate::server) fn identity_of_root(&self) -> Option<SavedIdentity> {
        identity_of_directory(self.root.as_directory().ok()?)
    }

    /// Replaces all nodes with saved ones, without opening files. `directory` is the identity of
    /// the shared directory at the time of the snapshot.
    ///
    /// # Errors
    ///
    /// Fails if the saved state is invalid.
    pub(in crate::server) fn restore(
        &mut self,
        saved: &[SavedNode],
        next_node: u64,
        directory: Option<SavedIdentity>,
    ) -> Result<(), Errno> {
        self.clear();
        if saved.len() > MAX_NODES {
            return Err(Errno::INVAL);
        }
        self.next_node = next_node.max(self.next_node);
        let is_same_directory = directory.is_some() && directory == self.identity_of_root();
        for node in saved {
            let name = CString::new(node.name.as_bytes()).map_err(|_| Errno::INVAL)?;
            check_name(&name)?;
            if !(ROOT.saturating_add(1)..self.next_node).contains(&node.id) {
                return Err(Errno::INVAL);
            }
            self.restored.insert(node.parent, &name, node.id);
            let node_without_file = Node {
                parent: node.parent,
                name,
                other_name: None,
                is_unlinked: false,
                kind: FileType::from_raw_mode(mode_from_guest(node.kind)),
                inode: None,
                saved: node.identity.filter(|_| is_same_directory),
                lookups: node.lookups,
                reference: None,
            };
            if self.by_number.insert(node.id, node_without_file).is_some() {
                return Err(Errno::INVAL);
            }
        }
        Ok(())
    }

    /// Returns these nodes and all directories above them, except the shared directory.
    fn with_ancestors(&self, nodes: impl Iterator<Item = u64>) -> BTreeSet<u64> {
        let mut found = BTreeSet::new();
        for id in nodes {
            let mut next = id;
            while let Some(node) = self.by_number.get(&next)
                && found.insert(next)
            {
                next = node.parent;
            }
        }
        found
    }

    /// Examines whether the name of a node still refers to its file on the host. The file of a
    /// restored node may still be unknown, and then keeps its saved identity.
    fn examine_name(&mut self, id: u64) -> NameOnHost {
        let Some(node) = self.by_number.get(&id) else {
            return NameOnHost::Lost;
        };
        let Some(inode) = node.inode else {
            return NameOnHost::Kept(node.saved);
        };
        let place = self.place(id);
        let found = place.and_then(|(directory, name)| {
            let directory = directory.as_directory()?;
            // If the host replaces the file between the two calls, the second one detects it.
            let identity = identity_at(directory, &name);
            let attributes = statat(directory, &name, AtFlags::SYMLINK_NOFOLLOW);
            Ok((identity, attributes.map_err(stale_if_missing)?))
        });
        match found {
            Ok((identity, attributes)) if Inode::of(&attributes) == inode => {
                NameOnHost::Kept(identity)
            }
            Ok(_) | Err(Errno::STALE) => NameOnHost::Lost,
            Err(_) => NameOnHost::Kept(None),
        }
    }
}

/// Whether the name of a node still refers to its file on the host.
enum NameOnHost {
    /// The name refers to another file, or to none.
    Lost,
    /// The name refers to the file with this identity, which can be unknown.
    Kept(Option<SavedIdentity>),
}

/// Returns the importance of a node. `in_use` contains the open files, and the directories above
/// them.
fn priority_of(id: u64, node: &Node, in_use: &BTreeSet<u64>) -> Priority {
    if in_use.contains(&id) {
        Priority::InUse
    } else if node.kind == FileType::Directory {
        Priority::Directory
    } else {
        Priority::Other
    }
}

/// Returns the size of a saved node in bytes of JSON, including the comma after it.
fn size_of_saved(node: &SavedNode) -> usize {
    let numbers = [node.id, node.parent, node.kind.into(), node.lookups].map(digits_of);
    let name = node.name.as_bytes().len().saturating_mul(2);
    let identity = node.identity.as_ref().map_or(0, size_of_identity);
    let sizes = numbers.into_iter().chain([name, identity]);
    sizes.fold(FIXED_BYTES, usize::saturating_add)
}

/// Returns the size of the identity of a node in bytes of JSON, including the name of its field.
fn size_of_identity(identity: &SavedIdentity) -> usize {
    let json = serde_json::to_string(identity).map_or(0, |json| json.len());
    json.saturating_add(r#","identity":"#.len())
}

/// Returns the number of decimal digits.
fn digits_of(number: u64) -> usize {
    let digits = number.checked_ilog10().unwrap_or(0).saturating_add(1);
    usize::try_from(digits).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::rc::Rc;

    use super::*;
    use crate::system::FileReference;

    /// Returns a table with these nodes, whose files do not exist. Each has a number, the number of
    /// its directory, a name and a type.
    fn table(nodes: &[(u64, u64, &str, FileType)]) -> Nodes {
        let root = File::open(std::env::temp_dir()).unwrap();
        let mut table = Nodes::new(Rc::new(FileReference::of_open_file(root.into())), 16);
        for (id, parent, name, kind) in nodes {
            let node = Node {
                parent: *parent,
                name: CString::new(*name).unwrap(),
                other_name: None,
                is_unlinked: false,
                kind: *kind,
                inode: None,
                saved: (id % 2 == 0).then_some(SavedIdentity {
                    inode: *id,
                    created_seconds: -1,
                    created_nanoseconds: 999_999_999,
                }),
                lookups: *id * 100,
                reference: None,
            };
            table.by_number.insert(*id, node);
        }
        table
    }

    #[test]
    fn the_size_of_a_saved_node_is_that_of_its_json() {
        let file = FileType::RegularFile;
        let mut nodes = table(&[(9, 1, "a", file), (10, 1, &"b".repeat(255), file)]);
        let (saved, _) = nodes.save(usize::MAX, [9, 10].into_iter());
        for node in &saved {
            let json = serde_json::to_string(node).unwrap();
            assert_eq!(size_of_saved(node), json.len() + 1);
        }
        assert!(saved.iter().any(|node| node.identity.is_some()));
        assert_eq!(saved.len(), 2);
    }

    #[test]
    fn the_least_important_nodes_are_omitted_first() {
        let (file, directory) = (FileType::RegularFile, FileType::Directory);
        let mut nodes = table(&[
            (2, 1, "closed", file),
            (3, 1, "empty", directory),
            (4, 1, "above", directory),
            (5, 4, "opened", file),
        ]);
        let mut saved_up_to = |max_bytes| {
            let (saved, _) = nodes.save(max_bytes, [5].into_iter());
            let size: usize = saved.iter().map(size_of_saved).sum();
            assert!(size <= max_bytes, "{size} of {max_bytes} bytes");
            saved.iter().map(|node| node.id).collect::<Vec<_>>()
        };
        assert_eq!(saved_up_to(1000), [4, 5, 3, 2]);
        assert_eq!(saved_up_to(300), [4, 5, 3]);
        assert_eq!(saved_up_to(220), [4, 5]);
        assert_eq!(saved_up_to(10), [0; 0]);
    }
}
