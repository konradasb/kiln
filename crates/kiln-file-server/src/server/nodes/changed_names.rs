//! The names of nodes after the guest has created, renamed or removed a file.
//!
//! A node has one current name, which is the last one under which the guest found the file. A file
//! with several hard links also has others. The node remembers the previous one, so that the file
//! keeps a name if the guest removes the current one. A snapshot can then still contain the node.

use std::ffi::CStr;
use std::mem;
use std::os::fd::OwnedFd;

use rustix::fs::{AtFlags, statat};

use super::identity::identity_at;
use super::{Inode, Nodes};

impl Nodes {
    /// Returns the node of the file with this name, if the guest has looked it up. Opens its
    /// descriptor, so that the file remains usable after the removal of the name. `directory` is
    /// the open parent directory.
    pub(in crate::server) fn known_as(
        &mut self,
        parent: u64,
        directory: &OwnedFd,
        name: &CStr,
    ) -> Option<u64> {
        let attributes = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        self.identify(parent, name, &attributes, || identity_at(directory, name));
        let id = self.node_of(&attributes, parent, name)?;
        self.descriptor(id).ok()?;
        Some(id)
    }

    /// Returns whether two nodes refer to the same file.
    pub(in crate::server) fn are_same_file(&self, one: u64, other: u64) -> bool {
        let inode = |id| self.by_number.get(&id).and_then(|node| node.inode);
        one == other || inode(one).is_some_and(|known| inode(other) == Some(known))
    }

    /// Records that the guest has given an unused name to a file. A restored node with this name
    /// has therefore lost its file, and must not refer to the new one.
    pub(in crate::server) fn named(&mut self, parent: u64, name: &CStr) {
        for id in self.restored.nodes(parent, name) {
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
        if !node.is_named(parent, name) {
            return;
        }
        if self.takes_other_name(id) {
            return;
        }
        let Some(node) = self.by_number.get_mut(&id) else {
            return;
        };
        node.is_unlinked = true;
        if let Some((position, _)) = &node.descriptor {
            self.closable.remove(position);
        }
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
        let Ok(directory) = self.descriptor(parent) else {
            return false;
        };
        let found = statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW);
        let found = found.ok().map(|attributes| Inode::of(&attributes));
        found.is_some() && self.node(id).is_ok_and(|node| node.inode == found)
    }

    /// Records that the guest has replaced a name of a node, which consists of a directory and the
    /// name in it, by another one.
    pub(in crate::server) fn renamed(&mut self, id: u64, old: (u64, &CStr), new: (u64, &CStr)) {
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
            && let Some((position, _)) = &node.descriptor
        {
            self.closable.insert(*position, id);
        }
    }
}
