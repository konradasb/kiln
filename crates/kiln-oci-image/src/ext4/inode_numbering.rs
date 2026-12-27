//! The assignment of inodes to files.

use crate::file_tree::{FileTree, NodeId};

/// The inode of the root directory.
pub(super) const ROOT_INODE: u32 = 2;

/// The inode of the journal.
pub(super) const JOURNAL_INODE: u32 = 8;

/// The first inode after those with a special purpose.
pub(super) const FIRST_INODE: u32 = 11;

/// The files of a tree in the order of their inodes.
pub(super) struct Numbering {
    /// The files, each with the inode of its directory. The first one is the root directory, and the
    /// others follow from [`FIRST_INODE`].
    pub(super) files: Vec<(NodeId, u32)>,
    /// The inode of each node of the tree.
    inodes: Vec<u32>,
}

impl Numbering {
    /// Numbers all files. The files of a directory have consecutive numbers, because programs often
    /// read them together.
    pub(super) fn new(tree: &FileTree) -> Self {
        let mut numbering = Self {
            files: vec![(FileTree::ROOT, ROOT_INODE)],
            inodes: vec![0; tree.node_count()],
        };
        numbering.set_inode(FileTree::ROOT, ROOT_INODE);
        let mut next = FIRST_INODE;
        let mut index = 0;
        while let Some((node, _)) = numbering.files.get(index).copied() {
            let directory = numbering.inode(node);
            for (_, child) in tree.children(node) {
                if numbering.inode(child) == 0 {
                    numbering.set_inode(child, next);
                    numbering.files.push((child, directory));
                    next = next.saturating_add(1);
                }
            }
            index = index.saturating_add(1);
        }
        numbering
    }

    /// Returns the inode of a node, or zero if it has none yet.
    pub(super) fn inode(&self, node: NodeId) -> u32 {
        self.inodes.get(node.index()).copied().unwrap_or(0)
    }

    /// Sets the inode of a node.
    fn set_inode(&mut self, node: NodeId, number: u32) {
        if let Some(inode) = self.inodes.get_mut(node.index()) {
            *inode = number;
        }
    }

    /// Returns the number of used inodes, including those with a special purpose.
    pub(super) fn used_inodes(&self) -> u32 {
        // The memory limit of the tree keeps the number far below 2³².
        let files = u32::try_from(self.files.len()).unwrap_or(u32::MAX);
        files.saturating_add(FIRST_INODE).saturating_sub(2)
    }
}

/// Returns the inodes for files: the root directory, and then all without a special purpose.
pub(super) fn inode_numbers() -> impl Iterator<Item = u32> {
    std::iter::once(ROOT_INODE).chain(FIRST_INODE..)
}
