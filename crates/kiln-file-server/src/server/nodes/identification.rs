//! The files of restored nodes.
//!
//! A restored node knows only the name of its file, and learns the inode at the first use. The
//! guest can change names before that. The server therefore identifies the nodes with a name before
//! each change of it.

use std::ffi::CStr;

use rustix::fs::{AtFlags, FileType, Stat, statat};

use super::{Inode, Node, Nodes};
use crate::saved::SavedIdentity;
use crate::system::HAS_EQUAL_NAMES;

impl Nodes {
    /// Finds out whether the file with this name and these attributes is that of the restored nodes
    /// with this name. If it has another type or identity, the host has replaced the file of the
    /// nodes.
    pub(super) fn identify(
        &mut self,
        parent: u64,
        name: &CStr,
        found: &Stat,
        identity: impl Fn() -> Option<SavedIdentity>,
    ) {
        let kind = FileType::from_raw_mode(found.st_mode);
        for id in self.restored_nodes(parent, name) {
            let is_same = |node: &Node| node.kind == kind && !node.excludes(&identity);
            if self.node(id).is_ok_and(is_same) {
                self.learn_inode(id, Inode::of(found));
            } else {
                self.lose_file(id);
            }
        }
    }

    /// Returns the restored nodes with this name. If there are none, returns those with another
    /// name for the same directory entry, on a file system that has such names.
    pub(super) fn restored_nodes(&mut self, parent: u64, name: &CStr) -> Vec<u64> {
        let nodes = self.restored.nodes(parent, name);
        if !HAS_EQUAL_NAMES || !nodes.is_empty() {
            return nodes;
        }
        let similar = self.restored.similar_nodes(parent, name);
        if similar.is_empty() {
            return similar;
        }
        let Ok(directory) = self.reference(parent) else {
            return Vec::new();
        };
        let Ok(directory) = directory.as_directory() else {
            return Vec::new();
        };
        let inode_of = |name: &CStr| {
            let attributes = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW);
            attributes.ok().map(|attributes| Inode::of(&attributes))
        };
        let Some(inode) = inode_of(name) else {
            return Vec::new();
        };
        let is_same = |id: &u64| {
            let node = self.by_number.get(id);
            node.is_some_and(|node| inode_of(&node.name) == Some(inode))
        };
        similar.into_iter().filter(is_same).collect()
    }

    /// Records the inode of a restored node.
    pub(super) fn learn_inode(&mut self, id: u64, inode: Inode) {
        if let Some(node) = self.by_number.get_mut(&id) {
            node.inode = Some(inode);
            node.saved = None;
            self.restored.remove(node.parent, &node.name, id);
            self.by_inode.insert((inode, id));
        }
    }

    /// Records that the file of a restored node no longer exists.
    pub(super) fn lose_file(&mut self, id: u64) {
        if let Some(node) = self.by_number.get_mut(&id) {
            node.is_unlinked = true;
            self.restored.remove(node.parent, &node.name, id);
        }
    }
}
