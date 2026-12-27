//! The operations that a guest can request, with the numbers of Linux.

/// Defines the operations and their numbers.
macro_rules! operations {
    ($($(#[$comment:meta])* $name:ident = $number:literal,)*) => {
        /// The operation of a request.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub(crate) enum Operation {
            $($(#[$comment])* $name,)*
        }

        impl Operation {
            /// Returns the operation with this number, if the server supports it.
            pub(crate) fn from_number(number: u32) -> Option<Self> {
                match number {
                    $($number => Some(Self::$name),)*
                    _ => None,
                }
            }
        }
    };
}

operations! {
    /// `FUSE_LOOKUP`
    Lookup = 1,
    /// `FUSE_FORGET`
    Forget = 2,
    /// `FUSE_GETATTR`
    GetAttributes = 3,
    /// `FUSE_SETATTR`
    SetAttributes = 4,
    /// `FUSE_READLINK`
    ReadLink = 5,
    /// `FUSE_SYMLINK`
    SymbolicLink = 6,
    /// `FUSE_MKNOD`
    MakeNode = 8,
    /// `FUSE_MKDIR`
    MakeDirectory = 9,
    /// `FUSE_UNLINK`
    Unlink = 10,
    /// `FUSE_RMDIR`
    RemoveDirectory = 11,
    /// `FUSE_RENAME`
    Rename = 12,
    /// `FUSE_LINK`
    Link = 13,
    /// `FUSE_OPEN`
    Open = 14,
    /// `FUSE_READ`
    Read = 15,
    /// `FUSE_WRITE`
    Write = 16,
    /// `FUSE_STATFS`
    FileSystemStatus = 17,
    /// `FUSE_RELEASE`
    Release = 18,
    /// `FUSE_FSYNC`
    Synchronize = 20,
    /// `FUSE_SETXATTR`
    SetExtendedAttribute = 21,
    /// `FUSE_GETXATTR`
    GetExtendedAttribute = 22,
    /// `FUSE_LISTXATTR`
    ListExtendedAttributes = 23,
    /// `FUSE_REMOVEXATTR`
    RemoveExtendedAttribute = 24,
    /// `FUSE_INIT`
    Initialize = 26,
    /// `FUSE_OPENDIR`
    OpenDirectory = 27,
    /// `FUSE_READDIR`
    ReadDirectory = 28,
    /// `FUSE_RELEASEDIR`
    ReleaseDirectory = 29,
    /// `FUSE_FSYNCDIR`
    SynchronizeDirectory = 30,
    /// `FUSE_CREATE`
    Create = 35,
    /// `FUSE_INTERRUPT`
    Interrupt = 36,
    /// `FUSE_DESTROY`
    Destroy = 38,
    /// `FUSE_BATCH_FORGET`
    ForgetMany = 42,
    /// `FUSE_FALLOCATE`
    Allocate = 43,
    /// `FUSE_READDIRPLUS`
    ReadDirectoryPlus = 44,
    /// `FUSE_RENAME2`
    RenameWithFlags = 45,
    /// `FUSE_LSEEK`
    Seek = 46,
    /// `FUSE_SYNCFS`
    SynchronizeFileSystem = 50,
}
