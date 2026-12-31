//! The names of restored nodes whose files are not identified yet.
//!
//! A guest can be restored on a copy of the directory, whose files have other inode numbers. A
//! restored node is therefore known by its name until its file is opened. If the guest renames
//! or removes the file before that, the server must find the node by this name.

use std::collections::BTreeSet;
use std::ffi::{CStr, CString};

/// The nodes without a known inode, by name. A server that was not restored has none.
#[derive(Debug, Default)]
pub(super) struct RestoredNames {
    /// The parent directory, the name and the number of each node. Several nodes can have one name,
    /// if the host replaced the file before the snapshot.
    entries: BTreeSet<(u64, CString, u64)>,
}

impl RestoredNames {
    /// Adds a node with this name.
    pub(super) fn insert(&mut self, parent: u64, name: &CStr, id: u64) {
        self.entries.insert((parent, name.to_owned(), id));
    }

    /// Removes a node with this name.
    pub(super) fn remove(&mut self, parent: u64, name: &CStr, id: u64) {
        if !self.entries.is_empty() {
            self.entries.remove(&(parent, name.to_owned(), id));
        }
    }

    /// Returns all nodes with this name.
    pub(super) fn nodes(&self, parent: u64, name: &CStr) -> Vec<u64> {
        if self.entries.is_empty() {
            return Vec::new();
        }
        let first = (parent, name.to_owned(), u64::MIN);
        let last = (parent, name.to_owned(), u64::MAX);
        let entries = self.entries.range(first..=last);
        entries.map(|(_, _, id)| *id).collect()
    }

    /// Returns all nodes in a directory whose names can be another form of this name. The file
    /// system decides whether they are.
    pub(super) fn similar_nodes(&self, parent: u64, name: &CStr) -> Vec<u64> {
        if self.entries.is_empty() {
            return Vec::new();
        }
        let first = (parent, CString::default(), u64::MIN);
        let entries = self.entries.range(first..);
        let entries = entries.take_while(|(directory, _, _)| *directory == parent);
        let similar = entries.filter(|(_, other, _)| are_similar(other, name));
        similar.map(|(_, _, id)| *id).collect()
    }
}

/// Returns whether two names can be one on a file system that ignores case and normalization. Only
/// the file system knows this for characters outside of ASCII.
fn are_similar(one: &CStr, other: &CStr) -> bool {
    let (one, other) = (one.to_bytes(), other.to_bytes());
    !one.is_ascii() || !other.is_ascii() || one.eq_ignore_ascii_case(other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_are_found_by_their_directory_and_name() {
        let mut names = RestoredNames::default();
        names.insert(1, c"a", 2);
        names.insert(1, c"a", 5);
        names.insert(1, c"b", 3);
        names.insert(2, c"a", 4);
        assert_eq!(names.nodes(1, c"a"), [2, 5]);
        assert_eq!(names.nodes(2, c"a"), [4]);
        assert_eq!(names.nodes(2, c"b"), [0; 0]);
        assert_eq!(names.similar_nodes(1, c"A"), [2, 5]);
        assert_eq!(names.similar_nodes(1, c"\u{e9}"), [2, 5, 3]);
        assert_eq!(names.similar_nodes(1, c"c"), [0; 0]);
        names.remove(1, c"a", 2);
        assert_eq!(names.nodes(1, c"a"), [5]);
    }
}
