//! The open files and directories of a guest.

use std::collections::BTreeMap;
use std::mem;
use std::os::fd::OwnedFd;
use std::rc::Rc;

use rustix::fs::{FileType, OFlags};
use rustix::io::Errno;

use super::nodes::{MAX_NODES, Nodes, open_again};
use crate::Access;
use crate::saved::SavedHandle;
use crate::system::{open_flags_for_guest, open_flags_from_guest};

/// The flags of `open` that remain in effect while the file is open.
const LASTING: OFlags = OFlags::ACCMODE.union(OFlags::DIRECTORY).union(SYNCHRONOUS);

/// The flags of a file whose writes are durable.
pub(super) const SYNCHRONOUS: OFlags = OFlags::SYNC.union(OFlags::DSYNC);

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
#[derive(Debug)]
pub(super) struct Handles {
    /// The files, by handle number.
    by_number: BTreeMap<u64, Handle>,
    /// The next handle number. Numbers are not reused.
    next: u64,
    /// The maximum number of files.
    max_files: usize,
}

impl Handles {
    /// Returns a table without files. It has room for `max_files`, but not for more than a saved
    /// state can contain.
    pub(super) fn new(max_files: usize) -> Self {
        Self {
            by_number: BTreeMap::new(),
            next: 0,
            max_files: max_files.min(MAX_NODES),
        }
    }

    /// Closes all files.
    pub(super) fn clear(&mut self) {
        *self = Self::new(self.max_files);
    }

    /// Adds an open file and returns its number.
    ///
    /// # Errors
    ///
    /// Fails if the table is full.
    pub(super) fn add(&mut self, node: u64, flags: OFlags, file: OwnedFd) -> Result<u64, Errno> {
        if self.by_number.len() >= self.max_files {
            return Err(Errno::NFILE);
        }
        let id = self.next;
        self.next = id.checked_add(1).ok_or(Errno::NFILE)?;
        let handle = Handle {
            node,
            flags: flags.intersection(LASTING),
            file: Some(Rc::new(file)),
            has_transferred: false,
        };
        self.by_number.insert(id, handle);
        Ok(id)
    }

    /// Returns an open file. Opens it again if the server was restored.
    ///
    /// # Errors
    ///
    /// Fails if the handle does not exist, or the file cannot be opened again.
    pub(super) fn file(&mut self, id: u64, nodes: &mut Nodes) -> Result<Rc<OwnedFd>, Errno> {
        let handle = self.by_number.get_mut(&id).ok_or(Errno::BADF)?;
        if let Some(file) = &handle.file {
            return Ok(Rc::clone(file));
        }
        let file = Rc::new(nodes.open(handle.node, handle.flags)?);
        handle.file = Some(Rc::clone(&file));
        Ok(file)
    }

    /// Returns an open file for a change of its content, or `EBADF` if the guest has opened it only
    /// for reads. The host would refuse the change itself, but not the changes that precede it.
    pub(super) fn writable_file(
        &mut self,
        id: u64,
        nodes: &mut Nodes,
    ) -> Result<Rc<OwnedFd>, Errno> {
        let handle = self.by_number.get(&id).ok_or(Errno::BADF)?;
        if (handle.flags & OFlags::ACCMODE).is_empty() {
            return Err(Errno::BADF);
        }
        self.file(id, nodes)
    }

    /// Returns whether the guest expects each write to a file to be durable.
    pub(super) fn is_synchronous(&self, id: u64) -> bool {
        let handle = self.by_number.get(&id);
        handle.is_some_and(|handle| handle.flags.intersects(SYNCHRONOUS))
    }

    /// Opens the files of all handles of a node that are not open since a restore. This must
    /// precede the removal of the name, because the server cannot open a file without a name.
    ///
    /// Several nodes can refer to the file after a restore, and the guest can have it open through
    /// any of them.
    pub(super) fn open_files_of(&mut self, node: u64, nodes: &mut Nodes) {
        for (id, handle) in &mut self.by_number {
            if handle.file.is_some() || !nodes.are_same_file(handle.node, node) {
                continue;
            }
            match nodes.open(handle.node, handle.flags) {
                Ok(file) => handle.file = Some(Rc::new(file)),
                Err(error) => log::debug!("cannot reopen the file of handle {id}: {error}"),
            }
        }
    }

    /// Returns an open file for the device, which transfers its content itself from then on, and
    /// the flags for reopening the file.
    ///
    /// Returns `None` for the first transfer of a file, and for everything but a regular file: a
    /// hostile guest can open a directory as a file. Many files are small, and closed after a
    /// single transfer. Passing the descriptor would only delay these.
    pub(super) fn file_to_share(
        &mut self,
        id: u64,
        nodes: &mut Nodes,
    ) -> Option<(Rc<OwnedFd>, OFlags)> {
        let handle = self.by_number.get_mut(&id)?;
        let is_first = !mem::replace(&mut handle.has_transferred, true);
        if is_first || nodes.kind(handle.node) != Ok(FileType::RegularFile) {
            return None;
        }
        let flags = handle.flags;
        let file = self.file(id, nodes).ok()?;
        Some((file, flags))
    }

    /// Returns an open file of a node, if there is one.
    pub(super) fn any_file_of(&self, node: u64) -> Option<Rc<OwnedFd>> {
        let mut handles = self.by_number.values();
        handles.find_map(|handle| handle.file.clone().filter(|_| handle.node == node))
    }

    /// Closes a file.
    pub(super) fn close(&mut self, id: u64) {
        self.by_number.remove(&id);
    }

    /// Returns all open descriptors.
    pub(super) fn descriptors(&self) -> impl Iterator<Item = &OwnedFd> {
        let handles = self.by_number.values();
        handles.filter_map(|handle| handle.file.as_deref())
    }

    /// Replaces the descriptors of all directories. A forked server needs its own, because the
    /// position in a directory belongs to the descriptor and is shared with the parent. This also
    /// works for a directory that no longer has a name.
    pub(super) fn separate_directories(&mut self) {
        for handle in self.by_number.values_mut() {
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
        self.by_number.values().map(|handle| handle.node)
    }

    /// Returns the saved form of all handles, and the next handle number.
    pub(super) fn save(&self) -> (Vec<SavedHandle>, u64) {
        let handles = self.by_number.iter().map(|(id, handle)| SavedHandle {
            id: *id,
            node: handle.node,
            flags: open_flags_for_guest(handle.flags),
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
        self.clear();
        self.next = next;
        if saved.len() > MAX_NODES {
            return Err(Errno::INVAL);
        }
        for handle in saved {
            if handle.id >= next {
                return Err(Errno::INVAL);
            }
            let flags = open_flags_from_guest(handle.flags).intersection(LASTING);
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
            if self.by_number.insert(handle.id, restored).is_some() {
                return Err(Errno::INVAL);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use super::*;

    #[test]
    fn a_state_can_contain_all_open_files() {
        let saved = (0..).take(MAX_NODES).map(|id| SavedHandle {
            id,
            node: 2,
            flags: 0,
        });
        let saved: Vec<_> = saved.collect();
        let next = u64::try_from(saved.len()).unwrap();
        let mut handles = Handles::new(usize::MAX);
        handles.restore(&saved, next, Access::ReadOnly).unwrap();
        let open = |handles: &mut Handles| {
            let file = File::open(std::env::temp_dir()).unwrap();
            handles.add(2, OFlags::RDONLY, file.into())
        };
        assert_eq!(open(&mut handles), Err(Errno::NFILE));
        handles.close(0);
        assert_eq!(open(&mut handles), Ok(next));
        assert_eq!(handles.save().0.len(), MAX_NODES);
        // A larger state must not take more memory.
        let too_many = SavedHandle {
            id: next,
            node: 2,
            flags: 0,
        };
        let saved = [saved, vec![too_many]].concat();
        let restored = handles.restore(&saved, next + 1, Access::ReadOnly);
        assert_eq!(restored, Err(Errno::INVAL));
        assert_eq!(handles.save().0.len(), 0);
    }
}
