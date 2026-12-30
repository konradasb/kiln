//! The content of files and directories.

use std::os::fd::OwnedFd;

use rustix::fs::{OFlags, SeekFrom, fstatvfs, seek};
use rustix::io::{Errno, pread, pwrite};

use super::Server;
use super::arguments::Arguments;
use crate::frame::MAX_CONTENT;
use crate::fuse::{self, DATA_ONLY};
use crate::open_file::appends;
use crate::{Access, system};

/// `SEEK_DATA` of Linux.
const SEEK_DATA: u32 = 3;

/// `SEEK_HOLE` of Linux.
const SEEK_HOLE: u32 = 4;

impl Server {
    /// `FUSE_OPEN`
    pub(super) fn open(&mut self, node: u64, mut arguments: Arguments<'_>) -> Result<(), Errno> {
        let request: fuse::Open = arguments.take()?;
        let flags = system::open_flags_from_guest(request.flags);
        let access = access_of(flags);
        if self.access == Access::ReadOnly && !(access & OFlags::ACCMODE).is_empty() {
            return Err(Errno::ROFS);
        }
        let file = self.open_file(node, flags)?;
        self.reply_handle(node, access, file)
    }

    /// Opens a file with the flags of a request, and truncates it if they say so.
    pub(super) fn open_file(&mut self, node: u64, flags: OFlags) -> Result<OwnedFd, Errno> {
        let file = self.nodes.open(node, access_of(flags))?;
        if flags.contains(OFlags::TRUNC) {
            self.revoke_capabilities(&file)?;
            system::truncate(&file, 0)?;
        }
        Ok(file)
    }

    /// `FUSE_OPENDIR`
    pub(super) fn open_directory(&mut self, node: u64) -> Result<(), Errno> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY;
        let directory = self.nodes.open(node, flags)?;
        self.reply_handle(node, flags, directory)
    }

    /// Replies with a new handle for an open file.
    fn reply_handle(&mut self, node: u64, flags: OFlags, file: OwnedFd) -> Result<(), Errno> {
        let handle = self.handles.add(node, flags, file)?;
        self.reply.push(&fuse::Opened {
            handle,
            ..Default::default()
        });
        Ok(())
    }

    /// `FUSE_RELEASE` and `FUSE_RELEASEDIR`
    pub(super) fn release(&mut self, mut arguments: Arguments<'_>) -> Result<(), Errno> {
        let request: fuse::OpenFile = arguments.take()?;
        self.handles.close(request.handle);
        self.listings.close(request.handle);
        Ok(())
    }

    /// `FUSE_READ`
    pub(super) fn read(&mut self, mut arguments: Arguments<'_>) -> Result<(), Errno> {
        let request: fuse::Transfer = arguments.take()?;
        let file = self.handles.file(request.handle, &mut self.nodes)?;
        let size = usize::try_from(request.size.min(MAX_CONTENT)).map_err(|_| Errno::INVAL)?;
        self.reply
            .push_with(size, |buffer| pread(&file, buffer, request.offset))
    }

    /// `FUSE_WRITE`
    pub(super) fn write(&mut self, mut arguments: Arguments<'_>) -> Result<(), Errno> {
        let request: fuse::Transfer = arguments.take()?;
        let size = usize::try_from(request.size).map_err(|_| Errno::INVAL)?;
        let content = arguments.rest().get(..size).ok_or(Errno::INVAL)?;
        let file = self
            .handles
            .writable_file(request.handle, &mut self.nodes)?;
        self.revoke_capabilities(&file)?;
        if self.writes_keep_privileges() {
            system::revoke_privileges(&file)?;
        }
        let written = if appends(&request) {
            system::append(&file, content, request.offset)?
        } else {
            pwrite(&file, content, request.offset)?
        };
        if !system::HAS_DURABLE_WRITES && self.handles.is_synchronous(request.handle) {
            system::synchronize_data(&file)?;
        }
        self.reply.push(&fuse::Written {
            size: u32::try_from(written).map_err(|_| Errno::IO)?,
            padding: 0,
        });
        Ok(())
    }

    /// Returns whether the host keeps the set-user-ID and the set-group-ID bit of a file that the
    /// server writes to. The guest could then run its own program on the host with the privileges
    /// of the owner.
    pub(super) const fn writes_keep_privileges(&self) -> bool {
        system::ROOT_KEEPS_PRIVILEGES && self.can_change_owners
    }

    /// `FUSE_FSYNC` and `FUSE_FSYNCDIR`
    pub(super) fn synchronize(&mut self, mut arguments: Arguments<'_>) -> Result<(), Errno> {
        let request: fuse::OpenFile = arguments.take()?;
        let file = self.handles.file(request.handle, &mut self.nodes)?;
        if request.flags & DATA_ONLY != 0 {
            system::synchronize_data(&file)
        } else {
            system::synchronize(&file)
        }
    }

    /// `FUSE_SYNCFS`
    pub(super) fn synchronize_file_system(&mut self) -> Result<(), Errno> {
        let root = self.nodes.open(fuse::ROOT, OFlags::DIRECTORY)?;
        system::synchronize_file_system(&root)
    }

    /// `FUSE_FALLOCATE`
    pub(super) fn allocate(&mut self, mut arguments: Arguments<'_>) -> Result<(), Errno> {
        let request: fuse::Allocate = arguments.take()?;
        let file = self
            .handles
            .writable_file(request.handle, &mut self.nodes)?;
        self.revoke_capabilities(&file)?;
        system::allocate(&file, request.mode, request.offset, request.size)
    }

    /// `FUSE_LSEEK`
    pub(super) fn seek(&mut self, mut arguments: Arguments<'_>) -> Result<(), Errno> {
        let request: fuse::Seek = arguments.take()?;
        let position = match request.origin {
            SEEK_DATA => SeekFrom::Data(request.offset),
            SEEK_HOLE => SeekFrom::Hole(request.offset),
            // The guest handles all other values itself.
            _ => return Err(Errno::INVAL),
        };
        let file = self.handles.file(request.handle, &mut self.nodes)?;
        let offset = seek(file, position)?;
        self.reply.push(&fuse::Position { offset });
        Ok(())
    }

    /// `FUSE_STATFS`
    pub(super) fn file_system_status(&mut self, node: u64) -> Result<(), Errno> {
        let file = self.nodes.reference(node)?;
        let status = fstatvfs(file.on_file_system()?)?;
        let small = |value: u64| u32::try_from(value).unwrap_or(u32::MAX);
        self.reply.push(&fuse::FileSystemStatus {
            blocks: status.f_blocks,
            free: status.f_bfree,
            available: status.f_bavail,
            files: status.f_files,
            free_files: status.f_ffree,
            block_size: small(status.f_bsize),
            name_length: small(status.f_namemax),
            fragment_size: small(status.f_frsize),
            ..Default::default()
        });
        Ok(())
    }
}

/// Returns the flags of `open` that the server passes to the host. The guest itself handles
/// `O_DIRECT` and `O_APPEND`, the latter with each write.
pub(super) fn access_of(flags: OFlags) -> OFlags {
    let mode = match flags & OFlags::ACCMODE {
        // Truncation requires write access.
        OFlags::RDONLY if flags.contains(OFlags::TRUNC) => OFlags::RDWR,
        mode => mode,
    };
    mode | (flags & OFlags::SYNC) | (flags & OFlags::DSYNC)
}
