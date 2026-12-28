//! The attributes of files, and their changes by a guest.

use std::os::fd::OwnedFd;
use std::rc::Rc;

use rustix::fs::{
    AtFlags, FileType, Gid, Mode, OFlags, Stat, Timespec, Timestamps, UTIME_NOW, UTIME_OMIT, Uid,
    chownat, fchmod, fstat, ftruncate, major, minor, utimensat,
};
use rustix::io::Errno;

use super::Server;
use super::arguments::Arguments;
use crate::ExtendedAttributes;
use crate::fuse::{self, GET_BY_HANDLE, set};

/// The time for which a guest can cache names and attributes, in seconds. Changes by the host or by
/// other guests are visible after this time.
pub(super) const VALID: u64 = 1;

impl Server {
    /// `FUSE_GETATTR`
    pub(super) fn get_attributes(
        &mut self,
        node: u64,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let request: fuse::GetAttributes = arguments.take()?;
        let file = if request.flags & GET_BY_HANDLE != 0 {
            self.handles.file(request.handle, &mut self.nodes)?
        } else {
            self.nodes.descriptor(node)?
        };
        self.reply_attributes(&file)
    }

    /// `FUSE_SETATTR`
    pub(super) fn set_attributes(
        &mut self,
        node: u64,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let request: fuse::SetAttributes = arguments.take()?;
        let is_set = |field| request.valid & field != 0;
        let file = self.nodes.descriptor(node)?;
        if is_set(set::MODE) {
            self.set_mode(node, &file, Mode::from_raw_mode(request.mode))?;
        }
        let owner = is_set(set::USER_ID).then(|| Uid::from_raw(request.user_id));
        let group = is_set(set::GROUP_ID).then(|| Gid::from_raw(request.group_id));
        if owner.is_some() || group.is_some() {
            self.set_owner(node, &file, owner, group)?;
        }
        if is_set(set::SIZE) {
            let handle = is_set(set::HANDLE).then_some(request.handle);
            self.set_size(node, handle, request.size)?;
        }
        set_times(
            &file,
            NewTime::of_access(&request),
            NewTime::of_modification(&request),
        )?;
        self.reply_attributes(&file)
    }

    /// Sets the mode of a file.
    fn set_mode(&mut self, node: u64, file: &OwnedFd, mode: Mode) -> Result<(), Errno> {
        let current = fstat(file)?;
        check_mode(mode, &current)?;
        let flags = if FileType::from_raw_mode(current.st_mode).is_dir() {
            OFlags::DIRECTORY
        } else {
            OFlags::empty()
        };
        // `fchmod` does not support an `O_PATH` descriptor.
        fchmod(self.nodes.open(node, flags)?, mode)
    }

    /// Sets the owner and the group of a file, as far as they are given.
    fn set_owner(
        &mut self,
        node: u64,
        file: &OwnedFd,
        owner: Option<Uid>,
        group: Option<Gid>,
    ) -> Result<(), Errno> {
        chownat(file, c"", owner, group, AtFlags::EMPTY_PATH)?;
        if self.extended_attributes == ExtendedAttributes::Unsupported
            || self.nodes.kind(node)? != FileType::RegularFile
        {
            return Ok(());
        }
        match self.file_with_attributes(node, Errno::PERM) {
            Ok(file) => self.revoke_capabilities(&file),
            // The server lacks the privileges of root. The owner is therefore the same as before,
            // and the capabilities remain valid.
            Err(Errno::ACCESS) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Sets the size of a file, which the guest may have open with this handle.
    fn set_size(&mut self, node: u64, handle: Option<u64>, size: u64) -> Result<(), Errno> {
        let writable = match handle {
            Some(handle) => self.handles.file(handle, &mut self.nodes)?,
            None => Rc::new(self.nodes.open(node, OFlags::WRONLY)?),
        };
        self.revoke_capabilities(&writable)?;
        ftruncate(writable, size)
    }

    /// Replies with the attributes of a file.
    fn reply_attributes(&mut self, file: &OwnedFd) -> Result<(), Errno> {
        let attributes = of_host(&fstat(file)?);
        self.reply.push(&fuse::AttributesReply {
            valid: VALID,
            attributes,
            ..Default::default()
        });
        Ok(())
    }
}

/// Checks that a guest does not set the set-user-ID or set-group-ID bit. If the server runs as
/// root, such a file would give every host user root privileges.
///
/// # Errors
///
/// Fails if the mode sets one of these bits and the file does not have it.
fn check_mode(mode: Mode, current: &Stat) -> Result<(), Errno> {
    let is_directory = FileType::from_raw_mode(current.st_mode).is_dir();
    let added = mode.difference(Mode::from_raw_mode(current.st_mode));
    if !is_directory && added.intersects(Mode::SUID.union(Mode::SGID)) {
        return Err(Errno::PERM);
    }
    Ok(())
}

/// Checks the mode of a new file in the same way.
///
/// # Errors
///
/// Fails if the mode has one of the bits.
pub(super) fn check_new_mode(mode: Mode) -> Result<(), Errno> {
    if mode.intersects(Mode::SUID.union(Mode::SGID)) {
        return Err(Errno::PERM);
    }
    Ok(())
}

/// The change of a time of a file.
#[derive(Clone, Copy, Debug)]
enum NewTime {
    /// The time stays the same.
    Unchanged,
    /// The current time of the host.
    Now,
    /// This time.
    At(Timespec),
}

impl NewTime {
    /// Returns the change of the access time in a request.
    fn of_access(request: &fuse::SetAttributes) -> Self {
        if request.valid & set::ACCESSED == 0 {
            Self::Unchanged
        } else if request.valid & set::ACCESSED_NOW != 0 {
            Self::Now
        } else {
            Self::at(request.accessed, request.accessed_ns)
        }
    }

    /// Returns the change of the modification time in a request.
    fn of_modification(request: &fuse::SetAttributes) -> Self {
        if request.valid & set::MODIFIED == 0 {
            Self::Unchanged
        } else if request.valid & set::MODIFIED_NOW != 0 {
            Self::Now
        } else {
            Self::at(request.modified, request.modified_ns)
        }
    }

    /// Returns the change to a time that the guest has chosen.
    fn at(seconds: u64, nanoseconds: u32) -> Self {
        Self::At(Timespec {
            // Times before 1970 are negative.
            tv_sec: seconds.cast_signed(),
            // Larger values are invalid, or have a special meaning for the kernel.
            tv_nsec: nanoseconds.min(999_999_999).into(),
        })
    }

    /// Returns the change in the format of `utimensat`.
    fn to_timespec(self) -> Timespec {
        let special = |tv_nsec| Timespec { tv_sec: 0, tv_nsec };
        match self {
            Self::Unchanged => special(UTIME_OMIT),
            Self::Now => special(UTIME_NOW),
            Self::At(time) => time,
        }
    }
}

/// Changes the times of a file.
fn set_times(file: &OwnedFd, accessed: NewTime, modified: NewTime) -> Result<(), Errno> {
    if let (NewTime::Unchanged, NewTime::Unchanged) = (accessed, modified) {
        return Ok(());
    }
    let times = Timestamps {
        last_access: accessed.to_timespec(),
        last_modification: modified.to_timespec(),
    };
    utimensat(file, c"", &times, AtFlags::EMPTY_PATH)
}

/// Returns the attributes of a host file in the format of the guest.
#[cfg_attr(
    target_arch = "aarch64",
    expect(
        clippy::useless_conversion,
        reason = "the number of links has 64 bits on x86-64"
    )
)]
pub(super) fn of_host(attributes: &Stat) -> fuse::Attributes {
    fuse::Attributes {
        inode: attributes.st_ino,
        size: attributes.st_size.cast_unsigned(),
        blocks: attributes.st_blocks.cast_unsigned(),
        accessed: attributes.st_atime.cast_unsigned(),
        modified: attributes.st_mtime.cast_unsigned(),
        changed: attributes.st_ctime.cast_unsigned(),
        accessed_ns: u32::try_from(attributes.st_atime_nsec).unwrap_or(0),
        modified_ns: u32::try_from(attributes.st_mtime_nsec).unwrap_or(0),
        changed_ns: u32::try_from(attributes.st_ctime_nsec).unwrap_or(0),
        mode: attributes.st_mode,
        links: u32::try_from(attributes.st_nlink).unwrap_or(u32::MAX),
        user_id: attributes.st_uid,
        group_id: attributes.st_gid,
        device: device_number(attributes.st_rdev),
        block_size: u32::try_from(attributes.st_blksize).unwrap_or(4096),
        flags: 0,
    }
}

/// Returns a device number as the kernel encodes it in 32 bits.
fn device_number(device: u64) -> u32 {
    let (major, minor) = (major(device), minor(device));
    (minor & 0xff) | (major << 8) | ((minor & !0xff) << 12)
}
