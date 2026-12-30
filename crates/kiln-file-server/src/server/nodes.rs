//! The files and directories that a guest has looked up.
//!
//! A guest refers to a file by a node number as long as the file is in its cache. A node stores the
//! directory and the name under which the guest found the file, and an `O_PATH` descriptor. A guest
//! can have far more nodes than a process can have descriptors, so the oldest descriptors are
//! closed. The file is then opened again by its name, and used only if it is still the same inode.
//!
//! The names also make the table independent of the process: a snapshot contains them, and a
//! restored server opens each file on its first use. Until then, the first file with the name and
//! type of a node counts as its file, unless the snapshot shows that it is another one. The guest
//! can change names meanwhile, so the server identifies the restored nodes with a name before each
//! change of this name.

mod identity;
mod restored_names;
mod state;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, CString};
use std::mem;
use std::os::fd::OwnedFd;
use std::rc::Rc;

use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, openat, statat};
use rustix::io::Errno;

use super::names::check_name;
use crate::fuse::ROOT;
use crate::saved::SavedIdentity;
use identity::{identity_at, identity_of};
use restored_names::RestoredNames;

/// The maximum number of nodes. Each takes about 200 bytes of memory, and a restored one about 100
/// more until its file is identified.
pub(super) const MAX_NODES: usize = 1 << 20;

/// The maximum depth of a directory.
const MAX_DEPTH: usize = 4096;

/// The flags for every opened file. Symbolic links are never followed, and a FIFO does not block
/// the server.
const ALWAYS: OFlags = OFlags::NOFOLLOW
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY);

/// The identity of an inode of the host.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Inode {
    /// The device of the file system.
    device: u64,
    /// The inode number.
    number: u64,
}

impl Inode {
    /// Returns the inode with these attributes.
    pub(super) fn of(attributes: &Stat) -> Self {
        Self {
            device: attributes.st_dev,
            number: attributes.st_ino,
        }
    }
}

/// A file or directory that the guest has looked up.
#[derive(Debug)]
struct Node {
    /// The parent directory.
    parent: u64,
    /// The name in the parent directory.
    name: CString,
    /// Whether that name no longer refers to the file. After that, only the descriptor does. A
    /// restored node without a descriptor has lost its file.
    is_unlinked: bool,
    /// The file type.
    kind: FileType,
    /// The inode, which is unknown after a restore until the file is opened.
    inode: Option<Inode>,
    /// The identity of the file in the snapshot, while the inode is unknown.
    saved: Option<SavedIdentity>,
    /// The number of lookups by the guest, without the forgotten ones.
    lookups: u64,
    /// The `O_PATH` descriptor, and its position in the order of opening.
    descriptor: Option<(u64, Rc<OwnedFd>)>,
}

impl Node {
    /// Returns whether the file has this name.
    fn is_named(&self, parent: u64, name: &CStr) -> bool {
        !self.is_unlinked && self.parent == parent && self.name.as_c_str() == name
    }

    /// Returns whether the snapshot shows that a file with this identity is another one.
    fn excludes(&self, found: impl FnOnce() -> Option<SavedIdentity>) -> bool {
        let saved = self.saved;
        saved.is_some_and(|saved| found().is_some_and(|found| found != saved))
    }
}

/// The table of nodes.
#[derive(Debug)]
pub(super) struct Nodes {
    /// The shared directory.
    root: Rc<OwnedFd>,
    /// All other nodes, by number.
    by_number: BTreeMap<u64, Node>,
    /// The nodes with a known inode. Two hard links of a file have one node, but can have two after
    /// a restore: a lookup of one name does not reveal that a restored node has the other.
    by_inode: BTreeSet<(Inode, u64)>,
    /// The restored nodes without a known inode, except those that have lost their file.
    restored: RestoredNames,
    /// The nodes whose descriptors can be closed, oldest first.
    closable: BTreeMap<u64, u64>,
    /// The maximum number of open descriptors.
    max_descriptors: usize,
    /// The next node number. Numbers are not reused.
    next_node: u64,
    /// The position of the next descriptor in `closable`.
    next_position: u64,
}

impl Nodes {
    /// Returns a table that contains only the shared directory and keeps this many descriptors.
    pub(super) fn new(root: Rc<OwnedFd>, max_descriptors: usize) -> Self {
        Self {
            root,
            by_number: BTreeMap::new(),
            by_inode: BTreeSet::new(),
            restored: RestoredNames::default(),
            closable: BTreeMap::new(),
            max_descriptors,
            next_node: ROOT.saturating_add(1),
            next_position: 0,
        }
    }

    /// Returns all open descriptors.
    pub(super) fn descriptors(&self) -> impl Iterator<Item = &OwnedFd> {
        let nodes = self.by_number.values();
        let descriptors = nodes.filter_map(|node| node.descriptor.as_ref());
        let descriptors = descriptors.map(|(_, descriptor)| &**descriptor);
        descriptors.chain([&*self.root])
    }

    /// Removes all nodes except the shared directory.
    pub(super) fn clear(&mut self) {
        *self = Self::new(Rc::clone(&self.root), self.max_descriptors);
    }

    /// Closes the descriptors of all nodes with a name.
    #[cfg(test)]
    pub(super) fn close_descriptors(&mut self) {
        while let Some((_, id)) = self.closable.pop_first() {
            if let Some(node) = self.by_number.get_mut(&id) {
                node.descriptor = None;
            }
        }
    }

    /// Looks up a name in a directory, and counts the lookup. Returns the node and the attributes
    /// of the file.
    ///
    /// # Errors
    ///
    /// Fails if the file does not exist, or the guest has too many nodes.
    pub(super) fn look_up(&mut self, parent: u64, name: &CStr) -> Result<(u64, Stat), Errno> {
        check_name(name)?;
        let directory = self.descriptor(parent)?;
        let file = openat(&directory, name, ALWAYS | OFlags::PATH, Mode::empty())?;
        let attributes = fstat(&file)?;
        self.identify(parent, name, &attributes, || identity_of(&file));
        let id = self.find_or_add(parent, name, &attributes)?;
        if self.node(id)?.descriptor.is_none() {
            self.keep_descriptor(id, Rc::new(file));
        }
        Ok((id, attributes))
    }

    /// Returns the node of the inode with these attributes after a lookup under this name.
    fn find_or_add(&mut self, parent: u64, name: &CStr, found: &Stat) -> Result<u64, Errno> {
        if let Some(id) = self.node_of(found, parent, name)
            && let Some(node) = self.by_number.get_mut(&id)
        {
            node.lookups = node.lookups.saturating_add(1);
            self.renamed(id, parent, name);
            return Ok(id);
        }
        if self.by_number.len() >= MAX_NODES {
            return Err(Errno::NOMEM);
        }
        let id = self.next_node;
        self.next_node = id.checked_add(1).ok_or(Errno::NOMEM)?;
        let inode = Inode::of(found);
        let node = Node {
            parent,
            name: name.to_owned(),
            is_unlinked: false,
            kind: FileType::from_raw_mode(found.st_mode),
            inode: Some(inode),
            saved: None,
            lookups: 1,
            descriptor: None,
        };
        self.by_number.insert(id, node);
        self.by_inode.insert((inode, id));
        Ok(id)
    }

    /// Returns the node of the file with these attributes, which was found under this name. If
    /// there are several, the one with this name takes precedence.
    fn node_of(&self, found: &Stat, parent: u64, name: &CStr) -> Option<u64> {
        let inode = Inode::of(found);
        let kind = FileType::from_raw_mode(found.st_mode);
        let mut other = None;
        for (_, id) in self.by_inode.range((inode, u64::MIN)..=(inode, u64::MAX)) {
            match self.by_number.get(id) {
                Some(node) if node.kind != kind => {
                    // The host has reused the inode number for another file.
                }
                Some(node) if node.is_named(parent, name) => return Some(*id),
                Some(_) => other = other.or(Some(*id)),
                None => {}
            }
        }
        other
    }

    /// Subtracts forgotten lookups from a node, and removes the node after the last one.
    pub(super) fn forget(&mut self, id: u64, lookups: u64) {
        let Some(node) = self.by_number.get_mut(&id) else {
            return;
        };
        node.lookups = node.lookups.saturating_sub(lookups);
        if node.lookups == 0 {
            self.remove(id);
        }
    }

    /// Removes a node.
    fn remove(&mut self, id: u64) {
        let Some(node) = self.by_number.remove(&id) else {
            return;
        };
        if let Some((position, _)) = node.descriptor {
            self.closable.remove(&position);
        }
        match node.inode {
            Some(inode) => drop(self.by_inode.remove(&(inode, id))),
            None => self.restored.remove(node.parent, &node.name, id),
        }
    }

    /// Returns a node other than the shared directory.
    fn node(&self, id: u64) -> Result<&Node, Errno> {
        self.by_number.get(&id).ok_or(Errno::STALE)
    }

    /// Returns the file type of a node.
    ///
    /// # Errors
    ///
    /// Fails if the node does not exist.
    pub(super) fn kind(&self, id: u64) -> Result<FileType, Errno> {
        if id == ROOT {
            return Ok(FileType::Directory);
        }
        self.node(id).map(|node| node.kind)
    }

    /// Returns the `O_PATH` descriptor of a node.
    ///
    /// # Errors
    ///
    /// Fails with `ESTALE` if the node does not exist, or its file has been moved or replaced on
    /// the host.
    pub(super) fn descriptor(&mut self, id: u64) -> Result<Rc<OwnedFd>, Errno> {
        // This loop runs from the node up to the first directory with an open descriptor.
        let mut closed = Vec::new();
        let mut next = id;
        let mut descriptor = loop {
            if next == ROOT {
                break Rc::clone(&self.root);
            }
            let node = self.node(next)?;
            if let Some((_, descriptor)) = &node.descriptor {
                break Rc::clone(descriptor);
            }
            if node.is_unlinked {
                return Err(Errno::STALE);
            }
            if closed.len() >= MAX_DEPTH {
                return Err(Errno::LOOP);
            }
            closed.push(next);
            next = node.parent;
        };
        for id in closed.into_iter().rev() {
            descriptor = Rc::new(self.open_in(&descriptor, id, OFlags::PATH)?);
            self.keep_descriptor(id, Rc::clone(&descriptor));
        }
        Ok(descriptor)
    }

    /// Opens the file of a node with these flags. The caller truncates it, because this must follow
    /// the check of the inode.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses, or with `ESTALE` if the file has been moved or replaced on the
    /// host.
    pub(super) fn open(&mut self, id: u64, flags: OFlags) -> Result<OwnedFd, Errno> {
        if id == ROOT {
            return open_again(&self.root, flags);
        }
        let node = self.node(id)?;
        if node.is_unlinked {
            return Err(Errno::STALE);
        }
        let parent = self.descriptor(node.parent)?;
        self.open_in(&parent, id, flags)
    }

    /// Returns the parent directory and the name of a node, for a system call that takes no
    /// descriptor of the file. The name still belonged to this file during the call.
    ///
    /// # Errors
    ///
    /// Fails with `ESTALE` if the guest has removed the name, or the file has been moved or
    /// replaced on the host.
    pub(super) fn place(&mut self, id: u64) -> Result<(Rc<OwnedFd>, CString), Errno> {
        let node = self.node(id)?;
        if node.is_unlinked {
            return Err(Errno::STALE);
        }
        let (parent, name) = (node.parent, node.name.clone());
        let parent = self.descriptor(parent)?;
        self.open_in(&parent, id, OFlags::PATH)?;
        Ok((parent, name))
    }

    /// Opens the file of a node in this directory, and checks that it is the right one.
    fn open_in(&mut self, parent: &OwnedFd, id: u64, flags: OFlags) -> Result<OwnedFd, Errno> {
        let node = self.node(id)?;
        if !flags.contains(OFlags::PATH)
            && !matches!(node.kind, FileType::RegularFile | FileType::Directory)
        {
            return Err(Errno::INVAL);
        }
        let file =
            openat(parent, &node.name, ALWAYS | flags, Mode::empty()).map_err(stale_if_missing)?;
        let attributes = fstat(&file)?;
        let inode = Inode::of(&attributes);
        if node.inode.is_some_and(|known| known != inode)
            || node.kind != FileType::from_raw_mode(attributes.st_mode)
        {
            return Err(Errno::STALE);
        }
        if node.excludes(|| identity_of(&file)) {
            self.lose_file(id);
            return Err(Errno::STALE);
        }
        if node.inode.is_none() {
            self.learn_inode(id, inode);
        }
        Ok(file)
    }

    /// Finds out whether the file with this name and these attributes is that of the restored nodes
    /// with this name. If it has another type or identity, the host has replaced the file of the
    /// nodes.
    fn identify(
        &mut self,
        parent: u64,
        name: &CStr,
        found: &Stat,
        identity: impl Fn() -> Option<SavedIdentity>,
    ) {
        let kind = FileType::from_raw_mode(found.st_mode);
        for id in self.restored.nodes(parent, name) {
            let is_same = |node: &Node| node.kind == kind && !node.excludes(&identity);
            if self.node(id).is_ok_and(is_same) {
                self.learn_inode(id, Inode::of(found));
            } else {
                self.lose_file(id);
            }
        }
    }

    /// Records the inode of a restored node.
    fn learn_inode(&mut self, id: u64, inode: Inode) {
        if let Some(node) = self.by_number.get_mut(&id) {
            node.inode = Some(inode);
            node.saved = None;
            self.restored.remove(node.parent, &node.name, id);
            self.by_inode.insert((inode, id));
        }
    }

    /// Records that the file of a restored node no longer exists.
    fn lose_file(&mut self, id: u64) {
        if let Some(node) = self.by_number.get_mut(&id) {
            node.is_unlinked = true;
            self.restored.remove(node.parent, &node.name, id);
        }
    }

    /// Stores the descriptor of a node, and closes the oldest one above the limit.
    fn keep_descriptor(&mut self, id: u64, descriptor: Rc<OwnedFd>) {
        let Some(node) = self.by_number.get_mut(&id) else {
            return;
        };
        let position = self.next_position;
        self.next_position = position.wrapping_add(1);
        node.descriptor = Some((position, descriptor));
        self.closable.insert(position, id);
        while self.closable.len() > self.max_descriptors
            && let Some((_, id)) = self.closable.pop_first()
        {
            if let Some(node) = self.by_number.get_mut(&id) {
                node.descriptor = None;
            }
        }
    }

    /// Returns the node of the file with this name, if the guest has looked it up. Opens its
    /// descriptor, so that the file remains usable after the removal of the name. `directory` is
    /// the open parent directory.
    pub(super) fn known_as(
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
    pub(super) fn are_same_file(&self, one: u64, other: u64) -> bool {
        let inode = |id| self.by_number.get(&id).and_then(|node| node.inode);
        one == other || inode(one).is_some_and(|known| inode(other) == Some(known))
    }

    /// Records that the guest has given an unused name to a file. A restored node with this name
    /// has therefore lost its file, and must not refer to the new one.
    pub(super) fn named(&mut self, parent: u64, name: &CStr) {
        for id in self.restored.nodes(parent, name) {
            self.lose_file(id);
        }
    }

    /// Records that the guest has removed a name of a node.
    pub(super) fn unlinked(&mut self, id: u64, parent: u64, name: &CStr) {
        let Some(node) = self.by_number.get_mut(&id) else {
            return;
        };
        if node.is_named(parent, name) {
            node.is_unlinked = true;
            if let Some((position, _)) = &node.descriptor {
                self.closable.remove(position);
            }
        }
    }

    /// Records that a node now has this name. The node may have lost the name that the server knew,
    /// but not a hard link with another name.
    pub(super) fn renamed(&mut self, id: u64, parent: u64, name: &CStr) {
        let Some(node) = self.by_number.get_mut(&id) else {
            return;
        };
        node.parent = parent;
        name.clone_into(&mut node.name);
        if mem::take(&mut node.is_unlinked)
            && let Some((position, _)) = &node.descriptor
        {
            self.closable.insert(*position, id);
        }
    }
}

/// Opens an open directory again with these flags.
pub(super) fn open_again(directory: &OwnedFd, flags: OFlags) -> Result<OwnedFd, Errno> {
    openat(directory, c".", ALWAYS | flags, Mode::empty())
}

/// Returns `ESTALE`, the error for a moved or replaced file. Linux repeats the lookup after this
/// error.
fn stale_if_missing(error: Errno) -> Errno {
    match error {
        Errno::NOENT | Errno::NOTDIR | Errno::LOOP => Errno::STALE,
        error => error,
    }
}
