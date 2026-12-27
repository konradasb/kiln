//! The messages of the guest: the header of each request, and the arguments of each operation.

use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

messages! {
    /// `fuse_in_header`
    RequestHeader {
        /// The size of the request with this header.
        size: u32,
        /// The number of the operation.
        operation: u32,
        /// The number of the request, which the reply repeats.
        unique: u64,
        /// The node of the request.
        node: u64,
        /// The user ID of the process in the guest.
        user_id: u32,
        /// The group ID of that process.
        group_id: u32,
        /// The ID of that process.
        process_id: u32,
        /// The size of extensions, in units of 8 bytes.
        extensions: u16,
        /// Unused.
        padding: u16,
    }

    /// `fuse_getattr_in`
    GetAttributes {
        /// Whether `handle` is valid.
        flags: u32,
        /// Unused.
        padding: u32,
        /// The open file.
        handle: u64,
    }

    /// `fuse_setattr_in`
    SetAttributes {
        /// The fields to set, see [`set`].
        valid: u32,
        /// Unused.
        padding: u32,
        /// The open file.
        handle: u64,
        /// The new size.
        size: u64,
        /// Unused.
        lock_owner: u64,
        /// The new time of the last access, in seconds.
        accessed: u64,
        /// The new time of the last write, in seconds.
        modified: u64,
        /// Ignored: the host sets it.
        changed: u64,
        /// The nanoseconds of `accessed`.
        accessed_ns: u32,
        /// The nanoseconds of `modified`.
        modified_ns: u32,
        /// Ignored.
        changed_ns: u32,
        /// The new permissions.
        mode: u32,
        /// Unused.
        unused: u32,
        /// The new owner.
        user_id: u32,
        /// The new group.
        group_id: u32,
        /// Unused.
        unused_also: u32,
    }

    /// `fuse_getxattr_in`, before the name, and `fuse_getxattr_out`
    ExtendedAttributeSize {
        /// The size of the buffer or of the content. A request with 0 asks for the size.
        size: u32,
        /// Unused.
        padding: u32,
    }

    /// `fuse_setxattr_in` without its extension, before the name and the value
    SetExtendedAttribute {
        /// The size of the value.
        size: u32,
        /// The flags of `setxattr`.
        flags: u32,
    }

    /// `fuse_mknod_in`, before the name
    MakeNode {
        /// The type and the permissions.
        mode: u32,
        /// The device number.
        device: u32,
        /// The umask, which the guest has applied.
        umask: u32,
        /// Unused.
        padding: u32,
    }

    /// `fuse_mkdir_in`, before the name
    MakeDirectory {
        /// The permissions.
        mode: u32,
        /// The umask, which the guest has applied.
        umask: u32,
    }

    /// `fuse_rename_in`, before both names
    Rename {
        /// The new directory.
        directory: u64,
    }

    /// `fuse_rename2_in`, before both names
    RenameWithFlags {
        /// The new directory.
        directory: u64,
        /// The flags of `renameat2`.
        flags: u32,
        /// Unused.
        padding: u32,
    }

    /// `fuse_link_in`, before the name
    Link {
        /// The node that gets another name.
        node: u64,
    }

    /// `fuse_open_in`
    Open {
        /// The flags of `open`.
        flags: u32,
        /// Unused.
        unused: u32,
    }

    /// `fuse_create_in`, before the name
    Create {
        /// The flags of `open`.
        flags: u32,
        /// The type and the permissions.
        mode: u32,
        /// The umask, which the guest has applied.
        umask: u32,
        /// Unused.
        unused: u32,
    }

    /// The start of `fuse_release_in`, `fuse_fsync_in` and others
    OpenFile {
        /// The open file.
        handle: u64,
        /// Flags, whose meaning depends on the operation.
        flags: u32,
        /// Unused.
        padding: u32,
    }

    /// `fuse_read_in` and `fuse_write_in`
    Transfer {
        /// The open file.
        handle: u64,
        /// The start position.
        offset: u64,
        /// The number of bytes.
        size: u32,
        /// Unused.
        unused: u32,
        /// Unused.
        lock_owner: u64,
        /// The flags of the open file.
        flags: u32,
        /// Unused.
        padding: u32,
    }

    /// The start of `fuse_init_in`
    Initialize {
        /// The major version of the guest.
        major: u32,
        /// The minor version of the guest.
        minor: u32,
        /// The largest readahead.
        max_readahead: u32,
        /// The capabilities of the guest.
        capabilities: u32,
    }

    /// `fuse_fallocate_in`
    Allocate {
        /// The open file.
        handle: u64,
        /// The start position.
        offset: u64,
        /// The number of bytes.
        size: u64,
        /// The flags of `fallocate`.
        mode: u32,
        /// Unused.
        padding: u32,
    }

    /// `fuse_lseek_in`
    Seek {
        /// The open file.
        handle: u64,
        /// The start position.
        offset: u64,
        /// `SEEK_DATA` or `SEEK_HOLE`.
        origin: u32,
        /// Unused.
        padding: u32,
    }

    /// `fuse_forget_in`
    Forget {
        /// The number of forgotten lookups.
        lookups: u64,
    }

    /// `fuse_batch_forget_in`
    ForgetMany {
        /// The number of entries that follow.
        count: u32,
        /// Unused.
        padding: u32,
    }

    /// `fuse_forget_one`
    ForgetOne {
        /// The node.
        node: u64,
        /// The number of forgotten lookups.
        lookups: u64,
    }
}

/// Fields of [`SetAttributes`].
pub(crate) mod set {
    /// The permissions.
    pub(crate) const MODE: u32 = 1 << 0;
    /// The owner.
    pub(crate) const USER_ID: u32 = 1 << 1;
    /// The group.
    pub(crate) const GROUP_ID: u32 = 1 << 2;
    /// The size.
    pub(crate) const SIZE: u32 = 1 << 3;
    /// The time of the last access.
    pub(crate) const ACCESSED: u32 = 1 << 4;
    /// The time of the last write.
    pub(crate) const MODIFIED: u32 = 1 << 5;
    /// The open file.
    pub(crate) const HANDLE: u32 = 1 << 6;
    /// The time of the last access is now.
    pub(crate) const ACCESSED_NOW: u32 = 1 << 7;
    /// The time of the last write is now.
    pub(crate) const MODIFIED_NOW: u32 = 1 << 8;
}

/// The flag of [`GetAttributes`] that says that its handle is valid.
pub(crate) const GET_BY_HANDLE: u32 = 1 << 0;

/// The flag of `FUSE_FSYNC` that leaves out metadata.
pub(crate) const DATA_ONLY: u32 = 1 << 0;
