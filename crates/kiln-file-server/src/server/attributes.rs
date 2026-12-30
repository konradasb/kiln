//! The attributes of files, and their changes by a guest.

use std::rc::Rc;

use rustix::fs::{
    FileType, Gid, Mode, OFlags, Stat, Timespec, Timestamps, UTIME_NOW, UTIME_OMIT, Uid, fstat,
};
use rustix::io::Errno;

use super::Server;
use super::arguments::Arguments;
use crate::ExtendedAttributes;
use crate::fuse::{self, GET_BY_HANDLE, set};
use crate::system::{
    self, FileReference, device_for_guest, links_of, mode_for_guest, mode_from_guest,
};

/// The time for which a guest can cache names and attributes, in seconds. Changes by the host or by
/// other guests are visible after this time.
pub(super) const VALID: u64 = 1;

/// The number that refers to no user and to no group.
const NO_ID: u32 = u32::MAX;

impl Server {
    /// `FUSE_GETATTR`
    pub(super) fn get_attributes(
        &mut self,
        node: u64,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let request: fuse::GetAttributes = arguments.take()?;
        let attributes = if request.flags & GET_BY_HANDLE != 0 {
            fstat(self.handles.file(request.handle, &mut self.nodes)?)?
        } else {
            self.attributes(node)?
        };
        self.reply_attributes(&attributes);
        Ok(())
    }

    /// `FUSE_SETATTR`
    pub(super) fn set_attributes(
        &mut self,
        node: u64,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let request: fuse::SetAttributes = arguments.take()?;
        let is_set = |field| request.valid & field != 0;
        let file = self.file_to_change(node)?;
        if is_set(set::MODE) {
            self.set_mode(node, Mode::from_raw_mode(mode_from_guest(request.mode)))?;
        }
        let owner = is_set(set::USER_ID).then(|| user(request.user_id));
        let group = is_set(set::GROUP_ID).then(|| group(request.group_id));
        let (owner, group) = (owner.transpose()?, group.transpose()?);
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
        let attributes = file.attributes()?;
        self.reply_attributes(&attributes);
        Ok(())
    }

    /// Returns the attributes of a node. If the host has given its name to another file, the guest
    /// may still have the file open.
    fn attributes(&mut self, node: u64) -> Result<Stat, Errno> {
        let file = self.nodes.reference(node);
        match file.and_then(|file| file.attributes()) {
            Err(Errno::STALE) => fstat(self.handles.any_file_of(node).ok_or(Errno::STALE)?),
            result => result,
        }
    }

    /// Returns the reference for a change of the attributes. If the host has given the name of the
    /// file to another one, this is the file that the guest still has open.
    fn file_to_change(&mut self, node: u64) -> Result<Rc<FileReference>, Errno> {
        let file = self.nodes.reference(node);
        let is_valid = |file: &FileReference| {
            if file.depends_on_name() {
                file.attributes()?;
            }
            Ok(())
        };
        match file.and_then(|file| is_valid(&file).map(|()| file)) {
            Err(Errno::STALE) => {
                let open = self.handles.any_file_of(node).ok_or(Errno::STALE)?;
                let open = open.try_clone().map_err(|_| Errno::MFILE)?;
                Ok(Rc::new(FileReference::of_open_file(open)))
            }
            result => result,
        }
    }

    /// Sets the mode of a file.
    fn set_mode(&mut self, node: u64, mode: Mode) -> Result<(), Errno> {
        // `fchmodat2` also supports files that cannot be opened. But Landlock does not restrict
        // it, so the system call filter does not allow it.
        let file = self.file_with_attributes(node, Errno::OPNOTSUPP)?;
        if !FileType::from_raw_mode(fstat(&file)?.st_mode).is_dir() {
            check_file_mode(mode)?;
        }
        system::set_mode(&file, mode)
    }

    /// Sets the owner and the group of a file, as far as they are given.
    fn set_owner(
        &mut self,
        node: u64,
        file: &FileReference,
        owner: Option<Uid>,
        group: Option<Gid>,
    ) -> Result<(), Errno> {
        file.set_owner(owner, group)?;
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
            Some(handle) => self.handles.writable_file(handle, &mut self.nodes)?,
            None => Rc::new(self.nodes.open(node, OFlags::WRONLY)?),
        };
        self.revoke_capabilities(&writable)?;
        system::truncate(&writable, size)
    }

    /// Replies with the attributes of a file.
    fn reply_attributes(&mut self, attributes: &Stat) {
        self.reply.push(&fuse::AttributesReply {
            valid: VALID,
            attributes: of_host(attributes),
            ..Default::default()
        });
    }
}

/// Returns the user with this number.
///
/// # Errors
///
/// Fails if the number is that of no user. `chown` would then not change the owner.
pub(super) fn user(number: u32) -> Result<Uid, Errno> {
    if number == NO_ID {
        return Err(Errno::INVAL);
    }
    Ok(Uid::from_raw(number))
}

/// Returns the group with this number.
///
/// # Errors
///
/// Fails if the number is that of no group.
pub(super) fn group(number: u32) -> Result<Gid, Errno> {
    if number == NO_ID {
        return Err(Errno::INVAL);
    }
    Ok(Gid::from_raw(number))
}

/// Checks that a mode for a file that is not a directory has neither the set-user-ID nor the
/// set-group-ID bit. If the server runs as root, such a file would give every host user root
/// privileges.
///
/// This also applies to a file that already has the bit, so the check does not depend on the state
/// of the file.
///
/// # Errors
///
/// Fails if the mode has one of the bits.
pub(super) fn check_file_mode(mode: Mode) -> Result<(), Errno> {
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
fn set_times(file: &FileReference, accessed: NewTime, modified: NewTime) -> Result<(), Errno> {
    if let (NewTime::Unchanged, NewTime::Unchanged) = (accessed, modified) {
        return Ok(());
    }
    let times = Timestamps {
        last_access: accessed.to_timespec(),
        last_modification: modified.to_timespec(),
    };
    file.set_times(&times)
}

/// Returns the attributes of a host file in the format of the guest.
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
        mode: mode_for_guest(attributes.st_mode),
        links: links_of(attributes),
        user_id: attributes.st_uid,
        group_id: attributes.st_gid,
        device: device_for_guest(attributes),
        block_size: u32::try_from(attributes.st_blksize).unwrap_or(4096),
        flags: 0,
    }
}
