//! The merged files of all layers.
//!
//! The tree contains the properties of the files, and the positions of their content on the disk.
//! No path is ever resolved on the host: a symbolic link in a layer leads to another node of the
//! tree, and `..` in the root directory is the root directory.

mod removal;
mod resolution;

use std::collections::BTreeMap;
use std::collections::btree_map::Entry as Slot;
use std::mem;

use thiserror::Error;

use crate::ext4::{DeviceNumber, EncodedAttributes, Extent, MAX_LINKS};
use crate::limits::{
    MAX_FOLLOWED_BYTES, MAX_LINKS_IN_PATH, MAX_NAME_LENGTH, MAX_PATH_LENGTH, MAX_TREE_MEMORY,
};
use crate::tar::Timestamp;
pub(crate) use resolution::Place;

/// The permissions of a directory that no layer contains, but only a file in it.
const IMPLICIT_PERMISSIONS: u16 = 0o755;

/// The approximate memory for a file without its variable parts, in bytes.
const NODE_MEMORY: usize = size_of::<Node>() + 64;

/// The approximate memory for a name without its characters, in bytes. About half of the space in
/// the map of a large directory is unused, and each name is an allocation of its own.
const NAME_MEMORY: usize = 2 * MAP_ENTRY_SIZE + 16;

/// The approximate memory for the map of a directory with one file, in bytes. The map allocates
/// space for several files at once.
const MAP_MEMORY: usize = 11 * MAP_ENTRY_SIZE + 16;

/// The size of an entry in the map of a directory, in bytes.
const MAP_ENTRY_SIZE: usize = size_of::<Box<[u8]>>() + size_of::<DirectoryEntry>();

/// The number of a layer. The lowest layer has the number 0.
pub(crate) type LayerNumber = u16;

/// A file cannot be added to the tree.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum TreeError {
    /// The names and properties of all files need too much memory.
    #[error("the image has too many files")]
    TooManyFiles,
    /// The path is too long.
    #[error("the path has more than {MAX_PATH_LENGTH} bytes")]
    PathLength,
    /// A name in the path is too long.
    #[error("a name in the path has more than {MAX_NAME_LENGTH} bytes")]
    NameLength,
    /// The paths of all files together contain too many symbolic links.
    #[error("the paths of the image contain too many symbolic links")]
    FollowedLinks,
    /// The path contains a loop of symbolic links.
    #[error("the path contains more than {MAX_LINKS_IN_PATH} symbolic links")]
    LinksInPath,
    /// A part of the path is not a directory.
    #[error("a part of the path is not a directory")]
    NotADirectory,
    /// The root directory is replaced or removed.
    #[error("the root directory is not a directory")]
    Root,
    /// The target of a hard link does not exist.
    #[error("the target of the hard link does not exist")]
    LinkTarget,
    /// The target of a hard link is a directory.
    #[error("the target of the hard link is a directory")]
    LinkToDirectory,
    /// A file has too many names.
    #[error("the file has more than {MAX_LINKS} names")]
    TooManyLinks,
    /// The target of a symbolic link is empty.
    #[error("the target of the symbolic link is empty")]
    EmptyLink,
    /// The name of a removed file is invalid.
    #[error("the whiteout has no valid name")]
    Whiteout,
}

/// The number of a node.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct NodeId(u32);

impl NodeId {
    /// Returns the position of the node in the list of all nodes.
    pub(crate) fn index(self) -> usize {
        // Kiln supports only 64-bit hosts.
        usize::try_from(self.0).unwrap_or(usize::MAX)
    }
}

/// A file with its properties.
#[derive(Clone, Debug)]
pub(crate) struct Node {
    /// The permissions, with the bits for the user ID, the group ID and the sticky bit.
    pub(crate) permissions: u16,
    /// The ID of the user.
    pub(crate) user: u32,
    /// The ID of the group.
    pub(crate) group: u32,
    /// The time of the last modification.
    pub(crate) modified: Timestamp,
    /// The extended attributes.
    pub(crate) attributes: EncodedAttributes,
    /// The number of names. A removed file has none.
    pub(crate) links: u32,
    /// The type and the content.
    pub(crate) content: NodeContent,
}

/// The type of a file, and its content.
#[derive(Clone, Debug)]
pub(crate) enum NodeContent {
    /// A directory.
    Directory(Directory),
    /// A file.
    File {
        /// The size in bytes, including the holes.
        size: u64,
        /// The positions of the content on the disk.
        extents: Box<[Extent]>,
    },
    /// A symbolic link with this target.
    SymbolicLink(Box<[u8]>),
    /// A character device.
    CharacterDevice(DeviceNumber),
    /// A block device.
    BlockDevice(DeviceNumber),
    /// A named pipe.
    Pipe,
}

impl NodeContent {
    /// Returns the memory for the variable parts, in bytes.
    fn memory(&self) -> usize {
        match self {
            Self::File { extents, .. } => size_of_val::<[Extent]>(extents),
            Self::SymbolicLink(target) => target.len(),
            _ => 0,
        }
    }
}

/// The content of a directory.
#[derive(Clone, Debug, Default)]
pub(crate) struct Directory {
    /// The files, by their names.
    entries: BTreeMap<Box<[u8]>, DirectoryEntry>,
    /// The last layer that removed all files of the layers below it.
    cleared_by: Option<LayerNumber>,
}

/// A name in a directory.
#[derive(Clone, Copy, Debug)]
struct DirectoryEntry {
    /// The file.
    node: NodeId,
    /// The last layer that contains this name.
    layer: LayerNumber,
}

impl Directory {
    /// Returns the names and the files, in the order of the names.
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&[u8], NodeId)> {
        let entries = self.entries.iter();
        entries.map(|(name, entry)| (&**name, entry.node))
    }

    /// Returns the number of files.
    pub(crate) fn file_count(&self) -> usize {
        self.entries.len()
    }

    /// Returns the names.
    pub(crate) fn names(&self) -> impl Iterator<Item = &[u8]> {
        self.entries().map(|(name, _)| name)
    }
}

/// The merged files of the layers so far.
#[derive(Debug)]
pub(crate) struct FileTree {
    /// All files, including those that were removed.
    nodes: Vec<Node>,
    /// The memory that further files can use, in bytes.
    free_memory: usize,
    /// The bytes in the targets of symbolic links that further paths can follow.
    free_link_bytes: usize,
    /// The extents of removed files, whose blocks the disk can use again.
    released: Vec<Extent>,
}

impl FileTree {
    /// The root directory.
    pub(crate) const ROOT: NodeId = NodeId(0);

    /// Returns a tree with an empty root directory.
    pub(crate) fn new() -> Self {
        Self {
            nodes: vec![implicit_directory()],
            free_memory: MAX_TREE_MEMORY,
            free_link_bytes: MAX_FOLLOWED_BYTES,
            released: Vec::new(),
        }
    }

    /// Returns the number of nodes, including those that were removed.
    pub(crate) fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Returns a node.
    pub(crate) fn node(&self, id: NodeId) -> &Node {
        // Nodes are never removed from the list, and only the tree creates numbers.
        self.nodes.get(id.index()).unwrap_or(&NO_NODE)
    }

    /// Returns a node for a change.
    fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id.index())
    }

    /// Returns the content of a directory, or nothing if the node is not one.
    fn directory(&self, id: NodeId) -> Option<&Directory> {
        match &self.node(id).content {
            NodeContent::Directory(directory) => Some(directory),
            _ => None,
        }
    }

    /// Returns the content of a directory for a change.
    fn directory_mut(&mut self, id: NodeId) -> Option<&mut Directory> {
        match &mut self.node_mut(id)?.content {
            NodeContent::Directory(directory) => Some(directory),
            _ => None,
        }
    }

    /// Returns the names and the files in a directory. Other nodes have none.
    pub(crate) fn children(&self, id: NodeId) -> impl Iterator<Item = (&[u8], NodeId)> {
        self.directory(id).into_iter().flat_map(Directory::entries)
    }

    /// Returns the extents of the files that were removed since the last call.
    pub(crate) fn take_released(&mut self) -> Vec<Extent> {
        mem::take(&mut self.released)
    }

    /// Reserves memory.
    fn reserve(&mut self, size: usize) -> Result<(), TreeError> {
        let rest = self.free_memory.checked_sub(size);
        self.free_memory = rest.ok_or(TreeError::TooManyFiles)?;
        Ok(())
    }

    /// Creates a node without a name.
    fn create(&mut self, node: Node) -> Result<NodeId, TreeError> {
        let variable = node
            .content
            .memory()
            .saturating_add(node.attributes.memory());
        self.reserve(NODE_MEMORY.saturating_add(variable))?;
        let id = u32::try_from(self.nodes.len()).map_err(|_| TreeError::TooManyFiles)?;
        self.nodes.push(node);
        Ok(NodeId(id))
    }

    /// Adds a file at a place. It replaces the file that is there. A directory is merged with an
    /// existing one, and only its properties are replaced.
    ///
    /// # Errors
    ///
    /// Fails if the file is not a directory and the place is the root directory, or if there are
    /// too many files.
    pub(crate) fn insert(
        &mut self,
        place: &Place,
        node: Node,
        layer: LayerNumber,
    ) -> Result<(), TreeError> {
        let is_directory = matches!(node.content, NodeContent::Directory(_));
        let existing = match place {
            Place::Root if !is_directory => return Err(TreeError::Root),
            Place::Root => Some(Self::ROOT),
            Place::Name { directory, name } => self.child(*directory, name),
        };
        if let Some(existing) = existing.filter(|id| is_directory && self.directory(*id).is_some())
        {
            self.reserve(node.attributes.memory())?;
            if let Some(existing) = self.node_mut(existing) {
                let content = mem::replace(&mut existing.content, NodeContent::Pipe);
                let links = existing.links;
                *existing = Node {
                    links,
                    content,
                    ..node
                };
            }
            if let Place::Name { directory, name } = place {
                self.mark(*directory, name, layer);
            }
            return Ok(());
        }
        let id = self.create(node)?;
        self.set_child(place, id, layer)
    }

    /// Adds another name for an existing file.
    ///
    /// # Errors
    ///
    /// Fails if there is no such file, or if it is a directory.
    pub(crate) fn link(
        &mut self,
        place: &Place,
        target: &Place,
        layer: LayerNumber,
    ) -> Result<(), TreeError> {
        let target = match target {
            Place::Root => Self::ROOT,
            Place::Name { directory, name } => {
                self.child(*directory, name).ok_or(TreeError::LinkTarget)?
            }
        };
        if self.directory(target).is_some() {
            return Err(TreeError::LinkToDirectory);
        }
        if let Place::Name { directory, name } = place
            && self.child(*directory, name) == Some(target)
        {
            self.mark(*directory, name, layer);
            return Ok(());
        }
        if self.node(target).links >= MAX_LINKS {
            return Err(TreeError::TooManyLinks);
        }
        self.set_child(place, target, layer)
    }

    /// Returns the file with a name in a directory.
    fn child(&self, directory: NodeId, name: &[u8]) -> Option<NodeId> {
        let entry = self.directory(directory)?.entries.get(name)?;
        Some(entry.node)
    }

    /// Records that a layer contains a name.
    fn mark(&mut self, directory: NodeId, name: &[u8], layer: LayerNumber) {
        let directory = self.directory_mut(directory);
        if let Some(entry) = directory.and_then(|directory| directory.entries.get_mut(name)) {
            entry.layer = layer;
        }
    }

    /// Gives a node a name, and removes the file that had it.
    fn set_child(
        &mut self,
        place: &Place,
        node: NodeId,
        layer: LayerNumber,
    ) -> Result<(), TreeError> {
        let Place::Name { directory, name } = place else {
            return Err(TreeError::Root);
        };
        let entry = DirectoryEntry { node, layer };
        let parent = self.directory(*directory);
        let is_empty = parent.is_some_and(|parent| parent.entries.is_empty());
        let map_memory = if is_empty { MAP_MEMORY } else { 0 };
        self.reserve(name.len().saturating_add(NAME_MEMORY + map_memory))?;
        let entries = self
            .directory_mut(*directory)
            .ok_or(TreeError::NotADirectory)?;
        let replaced = match entries.entries.entry(name.clone()) {
            Slot::Vacant(slot) => {
                slot.insert(entry);
                None
            }
            Slot::Occupied(mut slot) => Some(slot.insert(entry).node),
        };
        if let Some(node) = self.node_mut(node) {
            node.links = node.links.saturating_add(1);
        }
        if let Some(replaced) = replaced {
            self.remove_node(replaced);
        }
        Ok(())
    }
}

/// A file that stands for one that does not exist.
static NO_NODE: Node = Node::new(0, NodeContent::Pipe);

impl Node {
    /// Returns a file that belongs to the superuser, and has no name.
    const fn new(permissions: u16, content: NodeContent) -> Self {
        Self {
            permissions,
            user: 0,
            group: 0,
            modified: Timestamp {
                seconds: 0,
                nanoseconds: 0,
            },
            attributes: EncodedAttributes::None,
            links: 0,
            content,
        }
    }
}

/// Returns an empty directory that no layer describes.
fn implicit_directory() -> Node {
    let content = NodeContent::Directory(Directory::default());
    Node::new(IMPLICIT_PERMISSIONS, content)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the memory that a tree reserves for `count` files that `add` adds.
    fn reserved(count: usize, add: impl Fn(&mut FileTree, usize)) -> usize {
        let mut tree = FileTree::new();
        for number in 0..count {
            add(&mut tree, number);
        }
        MAX_TREE_MEMORY - tree.free_memory
    }

    /// Adds a named pipe, or another name for the first one.
    fn add(tree: &mut FileTree, path: &str, is_link: bool) {
        let place = tree.place(path.as_bytes(), 0).unwrap();
        if is_link {
            let target = tree.existing_place(b"0").unwrap().unwrap();
            tree.link(&place, &target, 0).unwrap();
        } else {
            tree.insert(&place, Node::new(0, NodeContent::Pipe), 0)
                .unwrap();
        }
    }

    /// Otherwise, an image with millions of short names could use several times the limit. The
    /// expected numbers are the growth of a process with 3,000,000 names.
    #[test]
    fn the_memory_limit_covers_names_and_directories() {
        const COUNT: usize = 1000;
        let names = reserved(COUNT, |tree, number| {
            add(tree, &format!("{number:x}"), number > 0);
        });
        assert!(names >= 65 * COUNT, "{names}");
        let directories = reserved(COUNT, |tree, number| {
            add(tree, &format!("{number:x}/a"), false);
        });
        assert!(directories >= (420 + 150) * COUNT, "{directories}");
    }
}
