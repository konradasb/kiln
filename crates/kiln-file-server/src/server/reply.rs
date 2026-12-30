//! The reply to a request, in a reused buffer.

use rustix::io::Errno;
use zerocopy::{Immutable, IntoBytes};

use crate::frame::ReplyHeader as FrameReplyHeader;
use crate::fuse::ReplyHeader;
use crate::open_file::FileGrant;
use crate::system::error_for_guest;

/// The size of both headers.
const HEADERS_SIZE: usize = size_of::<FrameReplyHeader>() + size_of::<ReplyHeader>();

/// A partially written reply: the header of the frame, the FUSE header and a payload.
#[derive(Debug)]
pub(super) struct Reply {
    /// The bytes, and after them the remains of earlier replies. They stay initialized, so that a
    /// read does not have to clear its buffer first.
    bytes: Vec<u8>,
    /// The number of bytes that belong to this reply.
    size: usize,
    /// The maximum size of the headers and the payload together.
    max_size: usize,
    /// The grant for the file that is attached to the reply.
    grant: Option<FileGrant>,
}

impl Reply {
    /// Returns an empty reply.
    pub(super) fn new() -> Self {
        Self {
            bytes: Vec::new(),
            size: 0,
            max_size: 0,
            grant: None,
        }
    }

    /// Starts a new reply. The reply buffer of the guest has this size, including the FUSE header.
    /// `grant` is that for the attached file, if there is one.
    pub(super) fn begin(&mut self, capacity: usize, grant: Option<FileGrant>) {
        self.grant = grant;
        self.size = 0;
        self.push_bytes(&[0; HEADERS_SIZE]);
        self.max_size = capacity.saturating_add(size_of::<FrameReplyHeader>());
    }

    /// Returns the remaining capacity for payload.
    pub(super) fn room(&self) -> usize {
        self.max_size.saturating_sub(self.size)
    }

    /// Appends bytes to the payload.
    pub(super) fn push_bytes(&mut self, bytes: &[u8]) {
        self.extend(bytes.len()).copy_from_slice(bytes);
    }

    /// Appends `size` bytes with arbitrary content, and returns them.
    fn extend(&mut self, size: usize) -> &mut [u8] {
        let start = self.size;
        self.size = start.saturating_add(size);
        if self.bytes.len() < self.size {
            self.bytes.resize(self.size, 0);
        }
        self.bytes.get_mut(start..self.size).unwrap_or_default()
    }

    /// Appends a message to the payload.
    pub(super) fn push(&mut self, message: &(impl IntoBytes + Immutable)) {
        self.push_bytes(message.as_bytes());
    }

    /// Appends the bytes that `read` provides, `size` at most. `read` returns their number, and
    /// need not fill its buffer.
    pub(super) fn push_with(
        &mut self,
        size: usize,
        read: impl FnOnce(&mut [u8]) -> Result<usize, Errno>,
    ) -> Result<(), Errno> {
        let size = size.min(self.room());
        if size == 0 {
            return Ok(());
        }
        let start = self.size;
        let count = read(self.extend(size))?;
        self.size = start.saturating_add(count.min(size));
        Ok(())
    }

    /// Completes the reply to the request with this number, and returns the frame.
    pub(super) fn finish(&mut self, unique: u64, result: Result<(), Errno>) -> &[u8] {
        let result = match result {
            // The guest violated the protocol: its buffer is too small for the requested data.
            Ok(()) if self.size > self.max_size => Err(Errno::IO),
            result => result,
        };
        if result.is_err() {
            self.size = HEADERS_SIZE;
        }
        if self.size > self.max_size {
            // The buffer is too small even for an error.
            return self.finish_empty();
        }
        let size = self.size.saturating_sub(size_of::<FrameReplyHeader>());
        let size = u32::try_from(size).unwrap_or(u32::MAX);
        let error = result.err().map_or(0, error_for_guest);
        let header = ReplyHeader {
            size,
            error: error.wrapping_neg(),
            unique,
        };
        let frame = FrameReplyHeader::new(size, self.grant);
        // The buffer contains both headers.
        let _ = frame.write_to_prefix(&mut self.bytes);
        if let Some(rest) = self.bytes.get_mut(size_of::<FrameReplyHeader>()..) {
            let _ = header.write_to_prefix(rest);
        }
        self.frame()
    }

    /// Returns all bytes of the reply.
    fn frame(&self) -> &[u8] {
        self.bytes.get(..self.size).unwrap_or_default()
    }

    /// Completes an empty reply, which the guest does not receive. Returns the frame.
    pub(super) fn finish_empty(&mut self) -> &[u8] {
        self.size = 0;
        self.push(&FrameReplyHeader::new(0, self.grant));
        self.frame()
    }
}

/// Returns a frame with this payload for the VMM. The frame with a state can be large, so it does
/// not use the buffer of the replies to the guest, which the server keeps.
///
/// # Errors
///
/// Fails if the payload is too large.
pub(super) fn frame_for_vmm(payload: &[u8]) -> Result<Vec<u8>, Errno> {
    let size = u32::try_from(payload.len()).map_err(|_| Errno::FBIG)?;
    let header = FrameReplyHeader::new(size, None);
    Ok([header.as_bytes(), payload].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_never_exceeds_the_buffer_of_the_guest() {
        let mut reply = Reply::new();
        for capacity in 0..64 {
            reply.begin(capacity, None);
            reply.push_bytes(&[7; 20]);
            let size = reply.finish(1, Ok(())).len() - size_of::<FrameReplyHeader>();
            let expected = match capacity {
                0..16 => 0,
                16..36 => 16,
                _ => 36,
            };
            assert_eq!(size, expected, "{capacity}");
        }
    }

    #[test]
    fn a_read_is_limited_to_the_requested_size() {
        let mut reply = Reply::new();
        for size in [1 << 20, 10] {
            reply.begin(2 << 20, None);
            let read = |buffer: &mut [u8]| {
                assert_eq!(buffer.len(), size);
                buffer.fill(7);
                Ok(5)
            };
            reply.push_with(size, read).unwrap();
            // The remains of the earlier and longer reply are not sent.
            let frame = reply.finish(1, Ok(()));
            assert_eq!(frame[HEADERS_SIZE..], [7; 5]);
        }
    }

    #[test]
    fn an_error_has_no_payload() {
        let mut reply = Reply::new();
        reply.begin(4096, None);
        reply.push_bytes(&[7; 20]);
        let bytes = reply.finish(9, Err(Errno::NOENT));
        let mut expected = [16_u32.to_ne_bytes(), [0; 4]].concat();
        expected.extend(16_u32.to_ne_bytes());
        expected.extend((-2_i32).to_ne_bytes());
        expected.extend(9_u64.to_ne_bytes());
        assert_eq!(bytes, expected);
    }
}
