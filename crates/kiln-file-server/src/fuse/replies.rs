//! The messages of the server: the header of each reply, and the results of each operation.

use rustix::io::Errno;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

use crate::system::error_for_guest;

messages! {
    /// `fuse_out_header`
    ReplyHeader {
        /// The size of the reply with this header.
        size: u32,
        /// A negative error number, or 0.
        error: i32,
        /// The number of the request.
        unique: u64,
    }

    /// `fuse_attr`
    Attributes {
        /// The inode number.
        inode: u64,
        /// The size in bytes.
        size: u64,
        /// The number of 512-byte blocks.
        blocks: u64,
        /// The time of the last access, in seconds.
        accessed: u64,
        /// The time of the last write, in seconds.
        modified: u64,
        /// The time of the last change of the inode, in seconds.
        changed: u64,
        /// The nanoseconds of `accessed`.
        accessed_ns: u32,
        /// The nanoseconds of `modified`.
        modified_ns: u32,
        /// The nanoseconds of `changed`.
        changed_ns: u32,
        /// The type and the permissions.
        mode: u32,
        /// The number of hard links.
        links: u32,
        /// The ID of the owner.
        user_id: u32,
        /// The ID of the group.
        group_id: u32,
        /// The device number of a device node.
        device: u32,
        /// The preferred size of I/O.
        block_size: u32,
        /// Flags. None are used.
        flags: u32,
    }

    /// `fuse_entry_out`
    Entry {
        /// The node, or 0 if there is none.
        node: u64,
        /// Distinguishes nodes with the same number. Numbers are never reused.
        generation: u64,
        /// How long the guest may cache the name, in seconds.
        name_valid: u64,
        /// How long the guest may cache the attributes, in seconds.
        attributes_valid: u64,
        /// The nanoseconds of `name_valid`.
        name_valid_ns: u32,
        /// The nanoseconds of `attributes_valid`.
        attributes_valid_ns: u32,
        /// The attributes.
        attributes: Attributes,
    }

    /// `fuse_attr_out`
    AttributesReply {
        /// How long the guest may cache them, in seconds.
        valid: u64,
        /// The nanoseconds of `valid`.
        valid_ns: u32,
        /// Unused.
        padding: u32,
        /// The attributes.
        attributes: Attributes,
    }

    /// `fuse_open_out`
    Opened {
        /// The open file.
        handle: u64,
        /// Flags. None are used.
        flags: u32,
        /// Unused.
        padding: u32,
    }

    /// `fuse_write_out`
    Written {
        /// The number of bytes.
        size: u32,
        /// Unused.
        padding: u32,
    }

    /// `fuse_statfs_out`
    FileSystemStatus {
        /// The number of blocks.
        blocks: u64,
        /// The number of free blocks.
        free: u64,
        /// The number of free blocks for ordinary users.
        available: u64,
        /// The number of inodes.
        files: u64,
        /// The number of free inodes.
        free_files: u64,
        /// The preferred size of I/O.
        block_size: u32,
        /// The largest length of a name.
        name_length: u32,
        /// The size of a block.
        fragment_size: u32,
        /// Unused.
        padding: u32,
        /// Unused.
        spare: [u32; 6],
    }

    /// `fuse_init_out`
    Initialized {
        /// The major version of the server.
        major: u32,
        /// The minor version of the server.
        minor: u32,
        /// The largest readahead.
        max_readahead: u32,
        /// The capabilities that both sides have.
        capabilities: u32,
        /// The maximum number of background requests in flight.
        max_background: u16,
        /// The number of background requests above which the guest sends fewer.
        congestion_threshold: u16,
        /// The largest amount of data in one write.
        max_write: u32,
        /// The granularity of times, in nanoseconds.
        time_granularity: u32,
        /// The largest number of pages in one request.
        max_pages: u16,
        /// Unused: there is no DAX window.
        map_alignment: u16,
        /// Unused.
        unused: [u32; 8],
    }

    /// `fuse_lseek_out`
    Position {
        /// The resulting position.
        offset: u64,
    }

    /// `fuse_dirent`, before the name, which is padded to a multiple of 8 bytes
    DirectoryEntry {
        /// The inode number.
        inode: u64,
        /// The position of the next entry.
        next: u64,
        /// The length of the name.
        name_length: u32,
        /// The type, in the format of `d_type`.
        kind: u32,
    }
}

impl ReplyHeader {
    /// Returns a reply without a payload, with this error.
    pub(crate) fn error(unique: u64, error: Errno) -> Self {
        Self {
            size: 16,
            error: error_for_guest(error).wrapping_neg(),
            unique,
        }
    }
}
