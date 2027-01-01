//! The names of nodes after the guest has created, renamed or removed a file.
//!
//! A node has one current name, which is the last one under which the guest found the file. A file
//! with several hard links also has others. The node remembers the previous one, so that the file
//! keeps a name if the guest removes the current one. A snapshot can then still contain the node.

use std::collections::BTreeSet;
use std::ffi::CStr;
use std::mem;
use std::rc::Rc;

use rustix::fs::{AtFlags, statat};

use super::{Inode, Nodes};
use crate::system::{FileReference, HAS_EQUAL_NAMES, identity_at};

impl Nodes {
    /// Returns the node of the file with this name, if the guest has looked it up. Creates a
    /// reference that does not depend on the name, so that the file remains usable after the
    /// removal of the name. `directory` is the parent directory.
    pub(in crate::server) fn known_as(
        &mut self,
        parent: u64,
        directory: &FileReference,
        name: &CStr,
    ) -> Option<u64> {
        let directory = directory.as_directory().ok()?;
        let attributes = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        self.identify(parent, name, &attributes, || identity_at(directory, name));
        let id = self.node_of(&attributes, parent, name)?;
        let reference = self.reference(id).ok()?;
        if reference.depends_on_name() {
            match reference.without_name() {
                Ok(independent) => self.keep_reference(id, Rc::new(independent)),
                Err(_) => self.drop_reference(id),
            }
        }
        Some(id)
    }

    /// Drops the reference to the file of a node. The next use finds the file by its name again.
    fn drop_reference(&mut self, id: u64) {
        let node = self.by_number.get_mut(&id);
        if let Some((position, _)) = node.and_then(|node| node.reference.take()) {
            self.references.remove(position);
        }
    }

    /// Returns whether two nodes refer to the same file.
    pub(in crate::server) fn are_same_file(&self, one: u64, other: u64) -> bool {
        let inode = |id| self.by_number.get(&id).and_then(|node| node.inode);
        one == other || inode(one).is_some_and(|known| inode(other) == Some(known))
    }

    /// Records that the guest has given an unused name to a file. A restored node with this name
    /// has therefore lost its file, and must not refer to the new one.
    pub(in crate::server) fn named(&mut self, parent: u64, name: &CStr) {
        for id in self.restored_nodes(parent, name) {
            self.lose_file(id);
        }
    }

    /// Records that the guest has removed a name of a node.
    pub(in crate::server) fn unlinked(&mut self, id: u64, parent: u64, name: &CStr) {
        let Some(node) = self.by_number.get_mut(&id) else {
            return;
        };
        if node.was_named(parent, name) {
            node.other_name = None;
        }
        let has_name = !node.is_named(parent, name);
        if has_name && !(HAS_EQUAL_NAMES && self.has_lost_name(id)) {
            return;
        }
        if self.takes_other_name(id) {
            return;
        }
        let Some(node) = self.by_number.get_mut(&id) else {
            return;
        };
        node.is_unlinked = true;
        if let Some((position, _)) = &node.reference {
            self.references.file_removed(*position);
        }
        self.forget_inode_of_lost_file(id);
        self.drop_excess();
    }

    /// Returns whether the current name of a node no longer refers to its file. On a file system
    /// that ignores case, the guest can have removed it under a name that looks different.
    fn has_lost_name(&mut self, id: u64) -> bool {
        let Ok(node) = self.node(id) else {
            return false;
        };
        let (parent, name) = (node.parent, node.name.clone());
        !node.is_unlinked && !self.has_name(id, parent, &name)
    }

    /// Replaces the current name of a node, which no longer refers to its file, by the previous
    /// one. Returns false if the file has lost that name too.
    pub(super) fn takes_other_name(&mut self, id: u64) -> bool {
        let node = self.by_number.get_mut(&id);
        let other = node.and_then(|node| node.other_name.take());
        let other = other.filter(|(parent, name)| self.has_name(id, *parent, name));
        let (Some((parent, name)), Some(node)) = (other, self.by_number.get_mut(&id)) else {
            return false;
        };
        node.parent = parent;
        node.name = name;
        true
    }

    /// Returns whether this name refers to the file of a node with a known inode.
    fn has_name(&mut self, id: u64, parent: u64, name: &CStr) -> bool {
        let Ok(directory) = self.reference(parent) else {
            return false;
        };
        let Ok(directory) = directory.as_directory() else {
            return false;
        };
        let found = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW);
        let found = found.ok().map(|attributes| Inode::of(&attributes));
        found.is_some() && self.node(id).is_ok_and(|node| node.inode == found)
    }

    /// Records that the guest has replaced a name of a node, which consists of a directory and the
    /// name in it, by another one. This also applies to other nodes that refer to the file under
    /// the old name.
    pub(in crate::server) fn renamed(&mut self, id: u64, old: (u64, &CStr), new: (u64, &CStr)) {
        let mut nodes = self.nodes_named_like(id, old);
        nodes.insert(id);
        for id in nodes {
            self.rename_node(id, old, new);
        }
    }

    /// Returns the nodes that refer to the same file as this one, and have this name.
    fn nodes_named_like(&self, id: u64, (parent, name): (u64, &CStr)) -> BTreeSet<u64> {
        let node = self.by_number.get(&id);
        let Some((inode, kind)) = node.and_then(|node| Some((node.inode?, node.kind))) else {
            return BTreeSet::new();
        };
        let same = self.by_inode.range((inode, u64::MIN)..=(inode, u64::MAX));
        let is_named = |id: &u64| {
            let node = self.by_number.get(id);
            node.is_some_and(|node| node.kind == kind && node.is_named(parent, name))
        };
        same.map(|(_, id)| *id).filter(is_named).collect()
    }

    /// Replaces a name of a node by another one.
    fn rename_node(&mut self, id: u64, old: (u64, &CStr), new: (u64, &CStr)) {
        let Some(node) = self.by_number.get_mut(&id) else {
            return;
        };
        let other = node.other_name.take();
        let is_current = node.is_named(old.0, old.1);
        self.found_as(id, new.0, new.1);
        if is_current && let Some(node) = self.by_number.get_mut(&id) {
            node.other_name = other;
        }
    }

    /// Records that a node has this name. The node may have lost the name that the server knew, but
    /// not a hard link with another name.
    pub(super) fn found_as(&mut self, id: u64, parent: u64, name: &CStr) {
        let Some(node) = self.by_number.get_mut(&id) else {
            return;
        };
        if node.is_named(parent, name) {
            return;
        }
        let previous = (node.parent, mem::replace(&mut node.name, name.to_owned()));
        node.other_name = (!node.is_unlinked).then_some(previous);
        node.parent = parent;
        if mem::take(&mut node.is_unlinked)
            && let Some((position, _)) = &node.reference
        {
            self.references.file_named(*position);
        }
    }
}
