//! Names in directories: lookups, creation, links, renames and removal.

use std::ffi::CStr;
use std::rc::Rc;

use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, RenameFlags, linkat, mkdirat, openat, renameat_with,
    symlinkat, unlinkat,
};
use rustix::io::Errno;

use super::Server;
use super::arguments::Arguments;
use super::attributes::{VALID, check_file_mode, group, of_host, user};
use super::names::check_name;
use crate::fuse::{self, RequestHeader};
use crate::system::{self, FileReference, make_node, mode_from_guest, open_flags_from_guest};

/// The maximum length of a symbolic link target in Linux, including its zero byte.
const MAX_TARGET: usize = 4096;

/// The device number of a whiteout.
const WHITEOUT: u32 = 0;

impl Server {
    /// `FUSE_LOOKUP`
    pub(super) fn look_up(
        &mut self,
        parent: u64,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        self.reply_entry(parent, arguments.text()?)
    }

    /// Looks up a name and replies with its node.
    fn reply_entry(&mut self, parent: u64, name: &CStr) -> Result<(), Errno> {
        let entry = self.entry(parent, name)?;
        self.reply.push(&entry);
        Ok(())
    }

    /// Looks up a name and returns its node.
    pub(super) fn entry(&mut self, parent: u64, name: &CStr) -> Result<fuse::Entry, Errno> {
        let (node, attributes) = self.nodes.look_up(parent, name)?;
        Ok(fuse::Entry {
            node,
            name_valid: VALID,
            attributes_valid: VALID,
            attributes: of_host(&attributes),
            ..Default::default()
        })
    }

    /// `FUSE_READLINK`
    pub(super) fn read_link(&mut self, node: u64) -> Result<(), Errno> {
        let link = self.nodes.reference(node)?;
        self.reply
            .push_with(MAX_TARGET, |buffer| link.read_link(buffer))
    }

    /// `FUSE_SYMLINK`
    pub(super) fn make_symbolic_link(
        &mut self,
        header: &RequestHeader,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let (name, target) = (arguments.text()?, arguments.text()?);
        let directory = self.parent_of_new(header.node, name)?;
        symlinkat(target, directory.as_directory()?, name)?;
        self.nodes.named(header.node, name);
        self.give_to_caller(header, &directory, name)?;
        self.reply_entry(header.node, name)
    }

    /// `FUSE_MKNOD`
    pub(super) fn make_node(
        &mut self,
        header: &RequestHeader,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let request: fuse::MakeNode = arguments.take()?;
        let name = arguments.text()?;
        let mode = Mode::from_raw_mode(mode_from_guest(request.mode));
        check_file_mode(mode)?;
        let kind = match FileType::from_raw_mode(mode_from_guest(request.mode)) {
            // A mode without a type is that of a regular file.
            FileType::Unknown => FileType::RegularFile,
            kind @ (FileType::RegularFile | FileType::Fifo | FileType::Socket) => kind,
            // This is no device, but a whiteout: the mark of a deleted file in an overlay file
            // system. Linux allows every user to create it.
            kind @ FileType::CharacterDevice if request.device == WHITEOUT => kind,
            // A device node would give the guest access to a device of the host.
            _ => return Err(Errno::PERM),
        };
        let directory = self.parent_of_new(header.node, name)?;
        make_node(directory.as_directory()?, name, kind, mode)?;
        self.nodes.named(header.node, name);
        self.give_to_caller(header, &directory, name)?;
        self.reply_entry(header.node, name)
    }

    /// `FUSE_MKDIR`
    pub(super) fn make_directory(
        &mut self,
        header: &RequestHeader,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let request: fuse::MakeDirectory = arguments.take()?;
        let name = arguments.text()?;
        let directory = self.parent_of_new(header.node, name)?;
        let mode = Mode::from_raw_mode(mode_from_guest(request.mode));
        mkdirat(directory.as_directory()?, name, mode)?;
        self.nodes.named(header.node, name);
        self.give_to_caller(header, &directory, name)?;
        system::set_special_bits(&directory, name, mode)?;
        self.reply_entry(header.node, name)
    }

    /// `FUSE_CREATE`
    pub(super) fn create(
        &mut self,
        header: &RequestHeader,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let request: fuse::Create = arguments.take()?;
        let name = arguments.text()?;
        let mode = Mode::from_raw_mode(mode_from_guest(request.mode));
        check_file_mode(mode)?;
        let flags = open_flags_from_guest(request.flags);
        let directory = self.parent_of_new(header.node, name)?;
        let new = OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let access = super::content::access_of(flags);
        let file = match openat(directory.as_directory()?, name, new | access, mode) {
            Ok(file) => {
                self.nodes.named(header.node, name);
                self.give_to_caller(header, &directory, name)?;
                Some(file)
            }
            // Another process created the file meanwhile.
            Err(Errno::EXIST) if !flags.contains(OFlags::EXCL) => None,
            Err(error) => return Err(error),
        };
        let entry = self.entry(header.node, name)?;
        let file = match file {
            Some(file) => Ok(file),
            None => self.open_file(entry.node, flags),
        };
        let handle = file.and_then(|file| self.handles.add(entry.node, access, file));
        let handle = handle.inspect_err(|_| self.nodes.forget(entry.node, 1))?;
        self.reply.push(&entry);
        self.reply.push(&fuse::Opened {
            handle,
            ..Default::default()
        });
        Ok(())
    }

    /// `FUSE_LINK`
    pub(super) fn link(&mut self, parent: u64, mut arguments: Arguments<'_>) -> Result<(), Errno> {
        let request: fuse::Link = arguments.take()?;
        let name = arguments.text()?;
        let directory = self.parent_of_new(parent, name)?;
        let (old_directory, old_name) = self.nodes.place(request.node)?;
        linkat(
            old_directory.as_directory()?,
            &old_name,
            directory.as_directory()?,
            name,
            AtFlags::empty(),
        )?;
        self.nodes.named(parent, name);
        self.reply_entry(parent, name)
    }

    /// `FUSE_UNLINK` and `FUSE_RMDIR`
    pub(super) fn remove(
        &mut self,
        parent: u64,
        mut arguments: Arguments<'_>,
        flags: AtFlags,
    ) -> Result<(), Errno> {
        let name = arguments.text()?;
        check_name(name)?;
        let directory = self.nodes.reference(parent)?;
        let node = self.nodes.known_as(parent, &directory, name);
        if let Some(node) = node {
            self.handles.open_files_of(node, &mut self.nodes);
        }
        unlinkat(directory.as_directory()?, name, flags)?;
        if let Some(node) = node {
            self.nodes.unlinked(node, parent, name);
        }
        Ok(())
    }

    /// `FUSE_RENAME` and `FUSE_RENAME2`. The remaining arguments are the names.
    pub(super) fn rename(
        &mut self,
        (parent, new_parent): (u64, u64),
        mut arguments: Arguments<'_>,
        flags: RenameFlags,
    ) -> Result<(), Errno> {
        let (name, new_name) = (arguments.text()?, arguments.text()?);
        check_name(name)?;
        check_name(new_name)?;
        let directory = self.nodes.reference(parent)?;
        let new_directory = self.nodes.reference(new_parent)?;
        let mut node = self.nodes.known_as(parent, &directory, name);
        let replaced = self.nodes.known_as(new_parent, &new_directory, new_name);
        if let Some(replaced) = replaced {
            if node.is_none() {
                // The second name may have identified a restored node of which the first is a hard
                // link.
                node = self.nodes.known_as(parent, &directory, name);
            }
            if !flags.contains(RenameFlags::EXCHANGE) {
                self.handles.open_files_of(replaced, &mut self.nodes);
            }
        }
        renameat_with(
            directory.as_directory()?,
            name,
            new_directory.as_directory()?,
            new_name,
            flags,
        )?;
        // A rename between two hard links of one file changes nothing.
        if let (Some(node), Some(replaced)) = (node, replaced)
            && self.nodes.are_same_file(node, replaced)
        {
            return Ok(());
        }
        self.nodes.named(new_parent, new_name);
        if let Some(replaced) = replaced {
            if flags.contains(RenameFlags::EXCHANGE) {
                self.nodes
                    .renamed(replaced, (new_parent, new_name), (parent, name));
            } else {
                self.nodes.unlinked(replaced, new_parent, new_name);
            }
        }
        if let Some(node) = node {
            self.nodes
                .renamed(node, (parent, name), (new_parent, new_name));
        }
        Ok(())
    }

    /// Returns the directory for a new file with this name.
    fn parent_of_new(&mut self, parent: u64, name: &CStr) -> Result<Rc<FileReference>, Errno> {
        check_name(name)?;
        self.nodes.reference(parent)
    }

    /// Assigns a new file to the user of the calling process in the guest. Without the privilege to
    /// do so, the server remains the owner.
    fn give_to_caller(
        &self,
        caller: &RequestHeader,
        directory: &FileReference,
        name: &CStr,
    ) -> Result<(), Errno> {
        if !self.can_change_owners {
            return Ok(());
        }
        // New files in a set-group-ID directory have the group of the directory.
        let mode = Mode::from_raw_mode(directory.attributes()?.st_mode);
        let group = (!mode.contains(Mode::SGID)).then(|| group(caller.group_id));
        rustix::fs::chownat(
            directory.as_directory()?,
            name,
            Some(user(caller.user_id)?),
            group.transpose()?,
            AtFlags::SYMLINK_NOFOLLOW,
        )
    }
}
