//! FUSE messages, as `include/uapi/linux/fuse.h` of Linux defines them.
//!
//! This module defines only the messages that the server handles. The names are those of Linux,
//! without the `fuse_` prefix and with whole words.

/// Defines messages: structures of integers without padding.
macro_rules! messages {
    ($($(#[$comment:meta])* $name:ident { $($(#[$about:meta])* $field:ident: $type:ty,)* })*) => {
        $(
            $(#[$comment])*
            #[derive(Clone, Copy, Debug, Default, FromBytes, Immutable, IntoBytes, KnownLayout)]
            #[repr(C)]
            pub(crate) struct $name {
                $($(#[$about])* pub(crate) $field: $type,)*
            }
        )*
    };
}

// These modules use the macro above.
mod operation;
mod replies;
mod requests;

pub(crate) use operation::Operation;
pub(crate) use replies::{
    Attributes, AttributesReply, DirectoryEntry, Entry, FileSystemStatus, Initialized, Opened,
    Position, ReplyHeader, Written,
};
pub(crate) use requests::{
    Allocate, Create, DATA_ONLY, ExtendedAttributeSize, Forget, ForgetMany, ForgetOne,
    GET_BY_HANDLE, GetAttributes, Initialize, Link, MakeDirectory, MakeNode, Open, OpenFile,
    Rename, RenameWithFlags, RequestHeader, Seek, SetAttributes, SetExtendedAttribute, Transfer,
    set,
};

/// The major version of the protocol.
pub(crate) const MAJOR: u32 = 7;

/// The minor version that the server speaks.
pub(crate) const MINOR: u32 = 38;

/// The oldest minor version that a guest may speak: the first one with virtio-fs, of Linux 5.4.
pub(crate) const OLDEST_MINOR: u32 = 31;

/// The node of the shared directory itself.
pub(crate) const ROOT: u64 = 1;

/// The capabilities that the server accepts from a guest.
pub(crate) mod capabilities {
    /// The guest may send several reads at a time.
    pub(crate) const ASYNC_READ: u32 = 1 << 0;
    /// `open` can truncate the file.
    pub(crate) const ATOMIC_TRUNCATE: u32 = 1 << 3;
    /// A write can be larger than a page.
    pub(crate) const BIG_WRITES: u32 = 1 << 5;
    /// The guest drops cached content once the attributes show a change.
    pub(crate) const AUTO_INVALIDATE: u32 = 1 << 12;
    /// A directory can be read with the attributes of its entries.
    pub(crate) const READDIR_PLUS: u32 = 1 << 13;
    /// The guest decides for each read whether it needs the attributes.
    pub(crate) const READDIR_PLUS_AUTO: u32 = 1 << 14;
    /// Asynchronous direct I/O runs asynchronously. Without this capability, a program in the guest
    /// has at most one direct transfer in flight, whatever its queue depth.
    pub(crate) const ASYNC_DIRECT_IO: u32 = 1 << 15;
    /// Lookups in one directory can run in parallel.
    pub(crate) const PARALLEL_DIRECTORY_OPERATIONS: u32 = 1 << 18;
    /// `max_pages` is valid.
    pub(crate) const MAX_PAGES: u32 = 1 << 22;
    /// The server removes the set-user-ID and set-group-ID bits and the capabilities of a program
    /// when its content or its owner changes. Without this promise, the guest looks for the
    /// capabilities before every write. The host removes the bits itself, because the server has no
    /// `CAP_FSETID`.
    pub(crate) const HANDLE_KILL_PRIVILEGES: u32 = 1 << 28;
    /// All supported capabilities.
    pub(crate) const ACCEPTED: u32 = ASYNC_READ
        | ATOMIC_TRUNCATE
        | BIG_WRITES
        | AUTO_INVALIDATE
        | READDIR_PLUS
        | READDIR_PLUS_AUTO
        | ASYNC_DIRECT_IO
        | PARALLEL_DIRECTORY_OPERATIONS
        | MAX_PAGES
        | HANDLE_KILL_PRIVILEGES;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks sizes against those of Linux.
    #[test]
    fn messages_have_the_sizes_of_linux() {
        assert_eq!(size_of::<RequestHeader>(), 40);
        assert_eq!(size_of::<ReplyHeader>(), 16);
        assert_eq!(size_of::<Attributes>(), 88);
        assert_eq!(size_of::<Entry>(), 128);
        assert_eq!(size_of::<AttributesReply>(), 104);
        assert_eq!(size_of::<SetAttributes>(), 88);
        assert_eq!(size_of::<Transfer>(), 40);
        assert_eq!(size_of::<FileSystemStatus>(), 80);
        assert_eq!(size_of::<Initialized>(), 64);
        assert_eq!(size_of::<Allocate>(), 32);
        assert_eq!(size_of::<DirectoryEntry>(), 24);
        assert_eq!(size_of::<ExtendedAttributeSize>(), 8);
        assert_eq!(size_of::<SetExtendedAttribute>(), 8);
    }
}
