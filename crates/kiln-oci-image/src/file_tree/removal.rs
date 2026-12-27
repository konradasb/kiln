//! The removal of files by later layers.
//!
//! A layer removes a file of the layers below it with a *whiteout*: an empty file whose name starts
//! with `.wh.`. The file `.wh..wh..opq` removes everything in its directory. Neither affects files of
//! the same layer, whatever their order in the archive.

use std::mem;

use super::{FileTree, LayerNumber, NodeContent, NodeId, Place};

impl FileTree {
    /// Removes a name of a node, whose entry is already removed. A file without a name is removed
    /// with its content, and a directory with all its files.
    pub(super) fn remove_node(&mut self, id: NodeId) {
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            let Some(node) = self.node_mut(id) else {
                continue;
            };
            node.links = node.links.saturating_sub(1);
            if node.links > 0 {
                continue;
            }
            node.attributes = super::EncodedAttributes::None;
            match mem::replace(&mut node.content, NodeContent::Pipe) {
                NodeContent::Directory(directory) => {
                    pending.extend(directory.entries.values().map(|entry| entry.node));
                }
                NodeContent::File { extents, .. } => self.released.extend(extents),
                _ => {}
            }
        }
    }

    /// Removes a file, unless `layer` contains it. If the file is a directory with files of this
    /// layer, only the other ones are removed.
    pub(crate) fn remove_lower(&mut self, place: &Place, layer: LayerNumber) {
        let Place::Name { directory, name } = place else {
            return;
        };
        let entries = self.directory(*directory).map(|parent| &parent.entries);
        let Some(entry) = entries.and_then(|entries| entries.get(name)).copied() else {
            return;
        };
        self.clear_lower(entry.node, layer);
        if entry.layer < layer
            && self.has_no_files(entry.node)
            && let Some(parent) = self.directory_mut(*directory)
        {
            parent.entries.remove(name);
            self.remove_node(entry.node);
        }
    }

    /// Returns whether a node is not a directory, or an empty one.
    fn has_no_files(&self, id: NodeId) -> bool {
        self.directory(id)
            .is_none_or(|directory| directory.entries.is_empty())
    }

    /// Removes all files in a directory and its subdirectories that `layer` does not contain.
    pub(crate) fn clear_lower(&mut self, id: NodeId, layer: LayerNumber) {
        // Each directory comes before its subdirectories.
        let mut directories = Vec::new();
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            let Some(directory) = self.directory_mut(id) else {
                continue;
            };
            // A layer can remove the same files many times. Without this check, the time would grow
            // with the square of the size of the layer.
            if directory.cleared_by.replace(layer) == Some(layer) {
                continue;
            }
            pending.extend(directory.entries.values().map(|entry| entry.node));
            directories.push(id);
        }
        while let Some(id) = directories.pop() {
            let Some(directory) = self.directory_mut(id) else {
                continue;
            };
            let mut entries = mem::take(&mut directory.entries);
            let removed = entries.extract_if(.., |_, entry| {
                entry.layer < layer && self.has_no_files(entry.node)
            });
            let removed: Vec<_> = removed.map(|(_, entry)| entry.node).collect();
            if let Some(directory) = self.directory_mut(id) {
                directory.entries = entries;
            }
            for node in removed {
                self.remove_node(node);
            }
        }
    }
}
