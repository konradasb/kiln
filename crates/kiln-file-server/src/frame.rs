//! Frames between the virtio-fs device and the file server.
//!
//! Every request has exactly one reply. Replies come in the order of the requests, except those to
//! [`FrameKind::Save`] and [`FrameKind::Fork`]. The server sends these over a socket that comes
//! with the frame, so the VM can stop waiting for them.
//!
//! FUSE itself has requests without a reply, such as `FUSE_FORGET`. Their reply here is empty, so
//! the device does not have to interpret the requests of the guest.

use rustix::io::Errno;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

use crate::fuse;
use crate::open_file::FileGrant;

/// The largest amount of file content in one request.
pub const MAX_CONTENT: u32 = 1 << 20;

/// The largest request of a guest, including the FUSE headers.
pub const MAX_REQUEST: u32 = MAX_CONTENT + 4096;

/// The largest saved state that either side accepts.
pub(crate) const MAX_STATE: u32 = 1 << 28;

/// The type of a frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FrameKind {
    /// Handle the FUSE request of a guest.
    Request,
    /// Handle the FUSE request of a guest that transfers content of an open file, and attach the
    /// file to the reply if the device may use it.
    RequestWithFile,
    /// Adopt a saved state and confirm that the server is ready. The state is empty for a new
    /// guest.
    Restore,
    /// Return the state over the socket sent with this frame.
    Save,
    /// Fork, and serve the second socket sent with this frame in the child process. The first
    /// socket is for the reply.
    Fork,
}

impl FrameKind {
    /// Returns the number in a frame header.
    const fn number(self) -> u32 {
        match self {
            Self::Request => 0,
            Self::Restore => 1,
            Self::Save => 2,
            Self::Fork => 3,
            Self::RequestWithFile => 4,
        }
    }

    /// Returns the kind with this number.
    fn from_number(number: u32) -> Option<Self> {
        let kinds = [
            Self::Request,
            Self::Restore,
            Self::Save,
            Self::Fork,
            Self::RequestWithFile,
        ];
        kinds.into_iter().find(|kind| kind.number() == number)
    }
}

/// The header of a frame to the server. The payload follows.
#[derive(Clone, Copy, Debug, Default, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
pub struct FrameHeader {
    /// The number of the kind.
    kind: u32,
    /// The size of the payload in bytes.
    size: u32,
    /// The size of the guest's reply buffer, or for [`FrameKind::Save`] the maximum size of the
    /// saved nodes, in bytes.
    capacity: u32,
}

impl FrameHeader {
    /// Returns the header of a FUSE request of a guest. The size is at most [`MAX_REQUEST`].
    #[must_use]
    pub const fn request(size: u32, capacity: u32) -> Self {
        Self {
            kind: FrameKind::Request.number(),
            size,
            capacity,
        }
    }

    /// Like [`Self::request`], for a request that transfers content of an open file. The server
    /// attaches this file to the reply if the device may use it.
    #[must_use]
    pub const fn request_with_file(size: u32, capacity: u32) -> Self {
        Self {
            kind: FrameKind::RequestWithFile.number(),
            size,
            capacity,
        }
    }

    /// Returns the header of a request for the state, with this maximum size of the saved nodes.
    pub(crate) const fn save(max_nodes_size: u32) -> Self {
        Self {
            kind: FrameKind::Save.number(),
            size: 0,
            capacity: max_nodes_size,
        }
    }

    /// Returns the header of another frame.
    pub(crate) const fn new(kind: FrameKind, size: u32) -> Self {
        Self {
            kind: kind.number(),
            size,
            capacity: 0,
        }
    }

    /// Returns the kind, the size of the payload, and the size of the reply buffer or of the saved
    /// nodes.
    ///
    /// # Errors
    ///
    /// Fails if the kind is unknown or the payload is too large.
    pub(crate) fn check(self) -> Result<(FrameKind, usize, usize), Errno> {
        let kind = FrameKind::from_number(self.kind).ok_or(Errno::PROTO)?;
        let limit = match kind {
            FrameKind::Request | FrameKind::RequestWithFile => MAX_REQUEST,
            FrameKind::Restore => MAX_STATE,
            FrameKind::Save | FrameKind::Fork => 0,
        };
        if self.size > limit {
            return Err(Errno::PROTO);
        }
        let size = usize::try_from(self.size).map_err(|_| Errno::PROTO)?;
        let capacity = usize::try_from(self.capacity).map_err(|_| Errno::PROTO)?;
        Ok((kind, size, capacity))
    }
}

/// The header of a reply. The payload follows.
#[derive(Clone, Copy, Debug, Default, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
pub struct ReplyHeader {
    /// The size of the payload in bytes.
    pub size: u32,
    /// The number of the grant for the attached file, or zero without a file.
    pub(crate) grant: u32,
}

impl ReplyHeader {
    /// Returns the header of a reply with a payload of this size.
    pub(crate) fn new(size: u32, grant: Option<FileGrant>) -> Self {
        Self {
            size,
            grant: grant.map_or(0, FileGrant::number),
        }
    }

    /// Returns the grant for the attached file, if there is one.
    #[must_use]
    pub fn grant(&self) -> Option<FileGrant> {
        FileGrant::from_number(self.grant)
    }
}

/// Returns the FUSE reply with an I/O error for the request with this FUSE header. The device sends
/// it after the server has exited.
#[must_use]
pub fn io_error_reply(request: &[u8; REQUEST_HEADER_SIZE]) -> [u8; ERROR_REPLY_SIZE] {
    let request: fuse::RequestHeader = zerocopy::transmute!(*request);
    let reply = fuse::ReplyHeader::error(request.unique, Errno::IO);
    zerocopy::transmute!(reply)
}

/// The size of the FUSE header of a request.
pub const REQUEST_HEADER_SIZE: usize = size_of::<fuse::RequestHeader>();

/// The size of a FUSE reply that reports an error.
pub const ERROR_REPLY_SIZE: usize = size_of::<fuse::ReplyHeader>();
