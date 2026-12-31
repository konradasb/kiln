//! The limit of open references to files.
//!
//! Each reference can keep a descriptor open. The table of nodes drops the oldest ones above a
//! limit, so that the server always has descriptors for its own requests.
//!
//! The server finds a file with a name again. A removed file is lost with its reference, so the
//! table drops such a reference only if there are very many. A guest that forgets its removed files
//! never reaches this limit.

use std::collections::BTreeMap;

/// The nodes with a reference, in the order of its creation.
#[derive(Debug)]
pub(super) struct References {
    /// The nodes whose files have a name, by the position of their reference.
    named: BTreeMap<u64, u64>,
    /// The nodes whose files the guest has removed, by the position of their reference.
    removed: BTreeMap<u64, u64>,
    /// The maximum number of references. At most half of them are to removed files.
    max: usize,
    /// The position of the next reference.
    next: u64,
}

impl References {
    /// Returns an empty set with this limit.
    pub(super) fn new(max: usize) -> Self {
        Self {
            named: BTreeMap::new(),
            removed: BTreeMap::new(),
            max,
            next: 0,
        }
    }

    /// Returns the maximum number of references.
    pub(super) fn max(&self) -> usize {
        self.max
    }

    /// Adds the reference of a node whose file has a name, and returns its position.
    pub(super) fn add(&mut self, node: u64) -> u64 {
        let position = self.next;
        self.next = position.wrapping_add(1);
        self.named.insert(position, node);
        position
    }

    /// Removes a reference.
    pub(super) fn remove(&mut self, position: u64) {
        self.named.remove(&position);
        self.removed.remove(&position);
    }

    /// Records that the guest has removed the file of a reference.
    pub(super) fn file_removed(&mut self, position: u64) {
        if let Some(node) = self.named.remove(&position) {
            self.removed.insert(position, node);
        }
    }

    /// Records that the file of a reference has a name again.
    pub(super) fn file_named(&mut self, position: u64) {
        if let Some(node) = self.removed.remove(&position) {
            self.named.insert(position, node);
        }
    }

    /// Removes the oldest reference above the limit, and returns its node.
    pub(super) fn take_excess(&mut self) -> Option<u64> {
        let count = self.named.len().saturating_add(self.removed.len());
        let oldest = if self.removed.len() > self.max / 2 {
            self.removed.pop_first()
        } else if count > self.max {
            self.named.pop_first()
        } else {
            None
        };
        oldest.map(|(_, node)| node)
    }

    /// Removes the oldest reference to a file with a name, and returns its node.
    #[cfg(test)]
    pub(super) fn take_named(&mut self) -> Option<u64> {
        self.named.pop_first().map(|(_, node)| node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removed_files_use_at_most_half_of_the_limit() {
        let mut references = References::new(4);
        let positions: Vec<_> = (10..14).map(|node| references.add(node)).collect();
        assert_eq!(references.take_excess(), None);
        for position in &positions[..2] {
            references.file_removed(*position);
        }
        assert_eq!(references.take_excess(), None);
        references.add(14);
        assert_eq!(references.take_excess(), Some(12));
        references.file_removed(positions[3]);
        assert_eq!(references.take_excess(), Some(10));
        assert_eq!(references.take_excess(), None);

        // A new hard link gives a file a name again.
        references.file_named(positions[1]);
        assert_eq!(references.take_named(), Some(11));
        references.remove(positions[3]);
        assert_eq!(references.take_named(), Some(14));
        assert_eq!(references.take_named(), None);
    }
}
