//! Extended attributes of files.
//!
//! The guest checks the permissions of its processes. The server only renames attributes that have
//! a meaning on the host.

use std::os::fd::OwnedFd;
use std::rc::Rc;

use rustix::buffer::spare_capacity;
use rustix::fs::{
    FileType, OFlags, XattrFlags, fgetxattr, fgetxattr_query, flistxattr, fremovexattr, fsetxattr,
};
use rustix::io::Errno;

use super::Server;
use super::arguments::Arguments;
use super::attribute_names::{CAPABILITIES, in_guest, is_privileged, on_host};
use crate::ExtendedAttributes;
use crate::fuse::{self, RequestHeader};

/// The maximum size of a value, and of the list of all names, in Linux.
const MAX_SIZE: u32 = 1 << 16;

impl Server {
    /// `FUSE_GETXATTR`
    pub(super) fn get_extended_attribute(
        &mut self,
        node: u64,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let request: fuse::ExtendedAttributeSize = arguments.take()?;
        let name = on_host(arguments.text()?)?;
        let file = self.file_with_attributes(node, Errno::NODATA)?;
        if request.size == 0 {
            let size = fgetxattr_query(&file, &*name)?;
            return self.reply_size(size);
        }
        let size = usize::try_from(request.size.min(MAX_SIZE)).map_err(|_| Errno::INVAL)?;
        let size = size.min(self.reply.room());
        self.reply
            .push_with(size, |buffer| fgetxattr(&file, &*name, buffer))
    }

    /// `FUSE_SETXATTR`
    pub(super) fn set_extended_attribute(
        &mut self,
        node: u64,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let request: fuse::SetExtendedAttribute = arguments.take()?;
        let name = on_host(arguments.text()?)?;
        let size = usize::try_from(request.size).map_err(|_| Errno::INVAL)?;
        let value = arguments.rest().get(..size).ok_or(Errno::INVAL)?;
        let file = self.file_with_attributes(node, Errno::PERM)?;
        let flags = XattrFlags::from_bits_retain(request.flags);
        fsetxattr(file, &*name, value, flags)
    }

    /// `FUSE_REMOVEXATTR`
    pub(super) fn remove_extended_attribute(
        &mut self,
        node: u64,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let name = on_host(arguments.text()?)?;
        let file = self.file_with_attributes(node, Errno::PERM)?;
        fremovexattr(file, &*name)
    }

    /// `FUSE_LISTXATTR`
    pub(super) fn list_extended_attributes(
        &mut self,
        header: &RequestHeader,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let request: fuse::ExtendedAttributeSize = arguments.take()?;
        let max_size = usize::try_from(MAX_SIZE).map_err(|_| Errno::INVAL)?;
        let mut on_host = Vec::with_capacity(max_size);
        match self.file_with_attributes(header.node, Errno::NODATA) {
            Ok(file) => drop(flistxattr(file, spare_capacity(&mut on_host))?),
            Err(Errno::NODATA) => {}
            Err(error) => return Err(error),
        }
        let mut names = Vec::new();
        for name in on_host.split(|byte| *byte == 0).filter_map(in_guest) {
            if header.user_id == 0 || !is_privileged(name) {
                names.extend_from_slice(name);
                names.push(0);
            }
        }
        if request.size == 0 {
            return self.reply_size(names.len());
        }
        if usize::try_from(request.size).is_ok_and(|size| size < names.len()) {
            return Err(Errno::RANGE);
        }
        self.reply.push_bytes(&names);
        Ok(())
    }

    /// Replies with the size of a value or a list.
    fn reply_size(&mut self, size: usize) -> Result<(), Errno> {
        self.reply.push(&fuse::ExtendedAttributeSize {
            size: u32::try_from(size).map_err(|_| Errno::IO)?,
            padding: 0,
        });
        Ok(())
    }

    /// Opens a file for access to its extended attributes or its mode, which an `O_PATH` descriptor
    /// does not support.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be opened. Fails with the error `without` if the file is neither a
    /// regular file nor a directory. The server does not open such files, and Linux allows no
    /// `user` attributes on them.
    pub(super) fn file_with_attributes(
        &mut self,
        node: u64,
        without: Errno,
    ) -> Result<Rc<OwnedFd>, Errno> {
        if !matches!(
            self.nodes.kind(node)?,
            FileType::RegularFile | FileType::Directory
        ) {
            return Err(without);
        }
        match self.nodes.open(node, OFlags::RDONLY) {
            Ok(file) => Ok(Rc::new(file)),
            // The file may be writable, but not readable.
            Err(Errno::ACCESS) => {
                let file = self.nodes.open(node, OFlags::WRONLY);
                file.map(Rc::new).map_err(|_| Errno::ACCESS)
            }
            // The guest may have removed the name of an open file.
            Err(Errno::STALE) => self.handles.any_file_of(node).ok_or(Errno::STALE),
            Err(error) => Err(error),
        }
    }

    /// Removes the capabilities that a guest has given to a program. Linux does this at each change
    /// of the content or the owner, and the guest relies on the server for it
    /// ([`HANDLE_KILL_PRIVILEGES`](fuse::capabilities::HANDLE_KILL_PRIVILEGES)).
    ///
    /// # Errors
    ///
    /// Fails if the file has capabilities that cannot be removed.
    pub(super) fn revoke_capabilities(&self, file: &OwnedFd) -> Result<(), Errno> {
        if self.extended_attributes == ExtendedAttributes::Unsupported {
            return Ok(());
        }
        let is_missing = |error| matches!(error, Errno::NODATA | Errno::OPNOTSUPP);
        // Most files have none, and this check needs no lock of the inode.
        if fgetxattr_query(file, CAPABILITIES).is_err_and(is_missing) {
            return Ok(());
        }
        match fremovexattr(file, CAPABILITIES) {
            Err(error) if !is_missing(error) => Err(error),
            _ => Ok(()),
        }
    }
}
