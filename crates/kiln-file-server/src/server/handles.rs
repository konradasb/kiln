//! The open files and directories of a guest.

use std::collections::BTreeMap;
use std::mem;
use std::os::fd::OwnedFd;
use std::rc::Rc;

use rustix::fs::OFlags;
use rustix::io::Errno;

use super::nodes::{MAX_NODES, Nodes, open_again};
use crate::Access;
use crate::saved::SavedHandle;

/// The flags of `open` that remain in effect while the file is open.
const LASTING: OFlags = OFlags::ACCMODE
    .union(OFlags::DIRECTORY)
    .union(OFlags::SYNC)
    .union(OFlags::DSYNC);

/// An open file or directory.
#[derive(Debug)]
struct Handle {
    /// The node.
    node: u64,
    /// The flags for reopening the file after a restore.
    flags: OFlags,
    /// The descriptor. After a restore, the file is opened again on its first use.
    file: Option<Rc<OwnedFd>>,
    /// Whether the guest has transferred content.
    has_transferred: bool,
}

/// The table of open files.
#[derive(Debug, Default)]
pub(super) struct Handles {
    /// The files, by handle number.
    handles: BTreeMap<u64, Handle>,
    /// The next handle number. Numbers are not reused.
    next: u64,
}

impl Handles {
    /// Adds an open file and returns its number.
    pub(super) fn add(&mut self, node: u64, flags: OFlags, file: OwnedFd) -> Result<u64, Errno> {
        let id = self.next;
        self.next = id.checked_add(1).ok_or(Errno::NFILE)?;
        let handle = Handle {
            node,
            flags: flags.intersection(LASTING),
            file: Some(Rc::new(file)),
            has_transferred: false,
        };
        self.handles.insert(id, handle);
        Ok(id)
    }

    /// Returns an open file. Opens it again if the server was restored.
    ///
    /// # Errors
    ///
    /// Fails if the handle does not exist, or the file cannot be opened again.
    pub(super) fn file(&mut self, id: u64, nodes: &mut Nodes) -> Result<Rc<OwnedFd>, Errno> {
        let handle = self.handles.get_mut(&id).ok_or(Errno::BADF)?;
        if let Some(file) = &handle.file {
            return Ok(Rc::clone(file));
        }
        let file = Rc::new(nodes.open(handle.node, handle.flags)?);
        handle.file = Some(Rc::clone(&file));
        Ok(file)
    }

    /// Opens the files of all handles of a node that are not open since a restore. This must precede
    /// the removal of the name, because the server cannot open a file without a name.
    pub(super) fn open_files_of(&mut self, node: u64, nodes: &mut Nodes) {
        for (id, handle) in &mut self.handles {
            if handle.node != node || handle.file.is_some() {
                continue;
            }
            match nodes.open(node, handle.flags) {
                Ok(file) => handle.file = Some(Rc::new(file)),
                Err(error) => log::debug!("cannot reopen the file of handle {id}: {error}"),
            }
        }
    }

    /// Returns an open file for the device, which transfers its content itself from then on, and
    /// the flags for reopening the file.
    ///
    /// Returns `None` for a directory, and for the first transfer of a file. Many files are small,
    /// and closed after a single transfer. Passing the descriptor would only delay these.
    pub(super) fn file_to_share(
        &mut self,
        id: u64,
        nodes: &mut Nodes,
    ) -> Option<(Rc<OwnedFd>, OFlags)> {
        let handle = self.handles.get_mut(&id)?;
        let is_first = !mem::replace(&mut handle.has_transferred, true);
        if is_first || handle.flags.contains(OFlags::DIRECTORY) {
            return None;
        }
        let flags = handle.flags;
        let file = self.file(id, nodes).ok()?;
        Some((file, flags))
    }

    /// Returns an open file of a node, if there is one.
    pub(super) fn any_file_of(&self, node: u64) -> Option<Rc<OwnedFd>> {
        let mut handles = self.handles.values();
        handles.find_map(|handle| handle.file.clone().filter(|_| handle.node == node))
    }

    /// Closes a file.
    pub(super) fn close(&mut self, id: u64) {
        self.handles.remove(&id);
    }

    /// Returns all open descriptors.
    pub(super) fn descriptors(&self) -> impl Iterator<Item = &OwnedFd> {
        let handles = self.handles.values();
        handles.filter_map(|handle| handle.file.as_deref())
    }

    /// Replaces the descriptors of all directories. A forked server needs its own, because the
    /// position in a directory belongs to the descriptor and is shared with the parent. This also
    /// works for a directory that no longer has a name.
    pub(super) fn separate_directories(&mut self) {
        for handle in self.handles.values_mut() {
            if let Some(file) = &handle.file
                && handle.flags.contains(OFlags::DIRECTORY)
            {
                // After an error, the next use of the handle opens the directory by its name.
                handle.file = open_again(file, handle.flags).ok().map(Rc::new);
            }
        }
    }

    /// Returns the node of each open file.
    pub(super) fn nodes(&self) -> impl Iterator<Item = u64> {
        self.handles.values().map(|handle| handle.node)
    }

    /// Returns the saved form of all handles, and the next handle number.
    pub(super) fn save(&self) -> (Vec<SavedHandle>, u64) {
        let handles = self.handles.iter().map(|(id, handle)| SavedHandle {
            id: *id,
            node: handle.node,
            flags: handle.flags.bits(),
        });
        (handles.collect(), self.next)
    }

    /// Replaces all handles with saved ones.
    ///
    /// # Errors
    ///
    /// Fails if the saved state is invalid.
    pub(super) fn restore(
        &mut self,
        saved: &[SavedHandle],
        next: u64,
        access: Access,
    ) -> Result<(), Errno> {
        *self = Self {
            next,
            ..Self::default()
        };
        if saved.len() > MAX_NODES {
            return Err(Errno::INVAL);
        }
        for handle in saved {
            if handle.id >= next {
                return Err(Errno::INVAL);
            }
            let flags = OFlags::from_bits_retain(handle.flags).intersection(LASTING);
            // A snapshot can come from an untrusted source.
            if access == Access::ReadOnly && !(flags & OFlags::ACCMODE).is_empty() {
                return Err(Errno::INVAL);
            }
            let restored = Handle {
                node: handle.node,
                flags,
                file: None,
                has_transferred: false,
            };
            if self.handles.insert(handle.id, restored).is_some() {
                return Err(Errno::INVAL);
            }
        }
        Ok(())
    }
}
