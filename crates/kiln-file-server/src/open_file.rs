//! Access of the device to the open files of a guest.
//!
//! The round trip to the server takes longer than the transfer of a small block. The server
//! therefore passes the descriptor of an open file to the device on request, and the device then
//! transfers the content between this file and the guest itself. This gives the VM process no
//! additional access: the server would execute the same transfers for it.
//!
//! The device only needs to understand the few requests that use an open file. This module extracts
//! them, so that all knowledge of the FUSE protocol remains in this crate.

use std::io;

use rustix::fs::OFlags;
use rustix::io::Errno;
use zerocopy::{FromBytes, IntoBytes};

use crate::frame::MAX_CONTENT;
use crate::fuse::{self, Operation, RequestHeader};

/// The transfers of an open file that the device may execute itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileGrant {
    /// Reads.
    Reads,
    /// Reads and writes, as far as the guest has opened the file for them.
    ReadsAndWrites,
}

impl FileGrant {
    /// Returns the number in the header of a reply. Zero stands for no grant.
    pub(crate) const fn number(self) -> u32 {
        match self {
            Self::Reads => 1,
            Self::ReadsAndWrites => 2,
        }
    }

    /// Returns the grant with this number.
    pub(crate) fn from_number(number: u32) -> Option<Self> {
        let grants = [Self::Reads, Self::ReadsAndWrites];
        grants.into_iter().find(|grant| grant.number() == number)
    }

    /// Returns whether the grant includes transfers in this direction.
    #[must_use]
    pub fn includes(self, direction: Direction) -> bool {
        self == Self::ReadsAndWrites || direction == Direction::Read
    }
}

/// The direction of a transfer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    /// From the file to the guest.
    Read,
    /// From the guest to the file.
    Write,
}

/// A transfer of file content in a request of the guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileTransfer {
    /// The direction.
    pub direction: Direction,
    /// The number of the open file.
    pub handle: u64,
    /// The position in the file.
    pub offset: u64,
    /// The number of bytes, which is at most [`MAX_CONTENT`]. The buffers of the guest can be
    /// smaller.
    pub size: u32,
    /// The number of the request.
    unique: u64,
}

impl FileTransfer {
    /// Returns the reply for a transfer with this result, which is the number of transferred
    /// bytes. The content of a read follows the reply.
    #[must_use]
    pub fn reply(&self, result: &io::Result<u32>) -> FileReply {
        let written_size = match (result, self.direction) {
            (Ok(_), Direction::Write) => size_of::<fuse::Written>(),
            _ => 0,
        };
        let count = *result.as_ref().unwrap_or(&0);
        let content = match self.direction {
            Direction::Read => count,
            Direction::Write => u32::try_from(written_size).unwrap_or(0),
        };
        let errno = |error| Errno::from_io_error(error).unwrap_or(Errno::IO);
        let header = match result {
            Ok(_) => fuse::ReplyHeader {
                size: FUSE_HEADER_SIZE.saturating_add(content),
                error: 0,
                unique: self.unique,
            },
            Err(error) => fuse::ReplyHeader::error(self.unique, errno(error)),
        };
        let written = fuse::Written {
            size: count,
            padding: 0,
        };
        FileReply {
            header,
            written,
            written_size,
        }
    }
}

/// The size of the header of a reply, as in its size field.
const FUSE_HEADER_SIZE: u32 = 16;

/// The start of a reply to a [`FileTransfer`].
#[derive(Clone, Copy, Debug)]
pub struct FileReply {
    /// The header.
    header: fuse::ReplyHeader,
    /// The payload of the reply to a write.
    written: fuse::Written,
    /// The size of `written` in the reply, which is zero for a read or an error.
    written_size: usize,
}

impl FileReply {
    /// The size of the header, after which the content of a read begins.
    pub const HEADER_SIZE: usize = size_of::<fuse::ReplyHeader>();

    /// The maximum size of the header and the payload.
    pub const MAX_HEADERS_SIZE: usize = Self::HEADER_SIZE + size_of::<fuse::Written>();

    /// Returns the header.
    #[must_use]
    pub fn header(&self) -> &[u8] {
        self.header.as_bytes()
    }

    /// Returns the payload, which is empty for a read.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        let payload = self.written.as_bytes();
        payload.get(..self.written_size).unwrap_or_default()
    }

    /// Returns the size of the reply, including the content of a read.
    #[must_use]
    pub const fn size(&self) -> u32 {
        self.header.size
    }
}

/// The effect of a request on the open files that the device knows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileUse {
    /// Transfers content of an open file. The device can execute this itself.
    Transfer(FileTransfer),
    /// Closes the open file with this number.
    Release(u64),
    /// Closes all open files. The server then reuses their numbers.
    ReleaseAll,
    /// None.
    None,
}

impl FileUse {
    /// The size of the start of a request that [`Self::of`] examines.
    pub const EXAMINED_SIZE: usize = size_of::<RequestHeader>() + size_of::<fuse::Transfer>();

    /// Returns the effect of the request that starts with these bytes. A request shorter than
    /// [`Self::EXAMINED_SIZE`] is followed by zeros.
    #[must_use]
    pub fn of(request: &[u8; Self::EXAMINED_SIZE]) -> Self {
        let Ok((header, arguments)) = RequestHeader::read_from_prefix(request) else {
            return Self::None;
        };
        let Ok(arguments) = fuse::Transfer::read_from_bytes(arguments) else {
            return Self::None;
        };
        let direction = match Operation::from_number(header.operation) {
            Some(Operation::Read) => Direction::Read,
            // The host appends atomically, which is a different system call.
            Some(Operation::Write) if !appends(&arguments) && arguments.size <= MAX_CONTENT => {
                Direction::Write
            }
            Some(Operation::Release) => return Self::Release(arguments.handle),
            Some(Operation::Initialize | Operation::Destroy) => return Self::ReleaseAll,
            _ => return Self::None,
        };
        Self::Transfer(FileTransfer {
            direction,
            handle: arguments.handle,
            offset: arguments.offset,
            size: arguments.size.min(MAX_CONTENT),
            unique: header.unique,
        })
    }
}

/// Returns whether a write appends to the file. The guest computes the end of the file from cached
/// attributes, which may be outdated if others write to the file too.
pub(crate) fn appends(request: &fuse::Transfer) -> bool {
    OFlags::from_bits_retain(request.flags).contains(OFlags::APPEND)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the start of a request.
    fn request(operation: u32, flags: OFlags) -> [u8; FileUse::EXAMINED_SIZE] {
        let header = RequestHeader {
            operation,
            unique: 7,
            ..Default::default()
        };
        let arguments = fuse::Transfer {
            handle: 3,
            offset: 4096,
            size: 512,
            flags: flags.bits(),
            ..Default::default()
        };
        let bytes = [header.as_bytes(), arguments.as_bytes()].concat();
        bytes.try_into().unwrap()
    }

    #[test]
    fn only_requests_with_open_files_have_an_effect() {
        let of = |operation, flags| FileUse::of(&request(operation, flags));
        let transfer = |direction| {
            FileUse::Transfer(FileTransfer {
                direction,
                handle: 3,
                offset: 4096,
                size: 512,
                unique: 7,
            })
        };
        let none = OFlags::empty();
        assert_eq!(of(15, none), transfer(Direction::Read));
        assert_eq!(of(16, none), transfer(Direction::Write));
        assert_eq!(of(16, OFlags::APPEND), FileUse::None);
        assert_eq!(of(18, none), FileUse::Release(3));
        assert_eq!(of(26, none), FileUse::ReleaseAll);
        assert_eq!(of(38, none), FileUse::ReleaseAll);
        assert_eq!(of(3, none), FileUse::None);
        assert_eq!(of(u32::MAX, none), FileUse::None);
    }

    #[test]
    fn a_reply_contains_the_result() {
        let transfer = |operation| match FileUse::of(&request(operation, OFlags::empty())) {
            FileUse::Transfer(transfer) => transfer,
            other => unreachable!("{other:?}"),
        };
        let numbers = |size: u32, error: i32| {
            let unique = 7_u64.to_ne_bytes();
            [&size.to_ne_bytes()[..], &error.to_ne_bytes(), &unique].concat()
        };
        let read = transfer(15).reply(&Ok(100));
        assert_eq!(
            (read.header(), read.payload()),
            (&*numbers(116, 0), &[][..])
        );
        let write = transfer(16).reply(&Ok(100));
        let count = [100_u32.to_ne_bytes(), [0; 4]].concat();
        assert_eq!(
            (write.header(), write.payload()),
            (&*numbers(24, 0), &*count)
        );
        for operation in [15, 16] {
            let failed = transfer(operation).reply(&Err(Errno::NOSPC.into()));
            assert_eq!(failed.header(), numbers(16, -28));
            assert_eq!(failed.payload(), &[0_u8; 0]);
        }
    }
}
