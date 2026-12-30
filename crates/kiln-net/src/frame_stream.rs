//! Ethernet frames over a stream socket, each preceded by its length as a big-endian `u32`. This is
//! the protocol of passt and of QEMU's `stream` network backend.
//!
//! A stream does not preserve frame boundaries: a read can end within a frame, and a write can
//! accept only part of one. Both partial frames are kept here and not in the task of a device
//! session. A paused or saved VM starts a new session on the same socket, and a lost partial frame
//! would corrupt everything after it.
//!
//! The length prefix takes the place of the last four bytes of the virtio header. Frames can
//! therefore be handed over in both directions without moving them.

use std::io::{self, Read, Write};
use std::net::Ipv4Addr;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::{Mutex, MutexGuard, PoisonError};

use kiln_memory::IoBuffers;
use kiln_units::{ByteSize, MacAddress};

/// The size of the length prefix.
const PREFIX_SIZE: usize = 4;

/// The size of the virtio header.
const HEADER_SIZE: usize = 12;

/// The size of the part of the virtio header that precedes the length prefix.
const HEADROOM: usize = HEADER_SIZE - PREFIX_SIZE;

/// The size of an Ethernet header, and so of the smallest valid frame.
const MIN_FRAME_SIZE: usize = 14;

/// The size of the largest valid frame: a 64 KiB packet with an Ethernet header and a VLAN tag.
const MAX_FRAME_SIZE: usize = 65_536 + 18;

/// The size of the receive buffer. One read can return many small frames.
const BUFFER_SIZE: usize = 128 << 10;

/// A connected stream socket that carries Ethernet frames.
#[derive(Debug)]
pub struct FrameStream {
    /// The socket, in non-blocking mode.
    socket: UnixStream,
    /// The partial frames of both directions.
    state: Mutex<StreamState>,
}

/// The partial frames of a stream.
#[derive(Debug)]
struct StreamState {
    /// Received bytes. The first [`HEADROOM`] bytes are never received data.
    incoming: Box<[u8]>,
    /// The offset of the first byte that is not consumed yet. It is at least [`HEADROOM`].
    start: usize,
    /// The offset after the last received byte.
    end: usize,
    /// The unsent part of a frame that the socket accepted only partially.
    outgoing: Vec<u8>,
    /// The number of bytes of `outgoing` that were sent since.
    flushed: usize,
    /// Whether the peer closed the connection or violated the protocol. The guest has no network
    /// from then on.
    is_closed: bool,
}

/// Exclusive access to a stream.
#[derive(Debug)]
pub(crate) struct StreamAccess<'stream> {
    /// The socket.
    socket: &'stream UnixStream,
    /// The partial frames.
    state: MutexGuard<'stream, StreamState>,
}

impl FrameStream {
    /// The MTU of the network, in bytes. It is the default of passt.
    pub const MTU: u16 = 65_520;

    /// Returns a stream over a connected socket.
    ///
    /// # Errors
    ///
    /// Fails if the socket cannot be set to non-blocking mode.
    pub fn new(socket: UnixStream) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            state: Mutex::new(StreamState {
                incoming: vec![0; BUFFER_SIZE].into_boxed_slice(),
                start: HEADROOM,
                end: HEADROOM,
                outgoing: Vec::new(),
                flushed: 0,
                is_closed: false,
            }),
        })
    }

    /// Announces the guest's addresses to the peer with a gratuitous ARP request.
    ///
    /// Until passt has received a frame, it sends to the broadcast address. Linux discards such
    /// frames if they carry TCP. A restored guest might send nothing by itself, and would never be
    /// reached.
    ///
    /// # Errors
    ///
    /// Fails if the peer has closed the connection.
    pub fn announce(&self, guest: MacAddress, address: Ipv4Addr) -> io::Result<()> {
        let (guest, address) = (guest.octets(), address.octets());
        let frame = [
            &[0xff; 6][..],
            &guest,
            // An ARP request for IPv4 over Ethernet.
            &[8, 6, 0, 1, 8, 0, 6, 4, 0, 1],
            &guest,
            &address,
            &[0; 6],
            &address,
        ]
        .concat();
        let size = u32::try_from(frame.len()).unwrap_or(u32::MAX);
        let mut socket = &self.socket;
        socket.write_all(&[&size.to_be_bytes()[..], &frame].concat())
    }

    /// Returns exclusive access to the stream.
    pub(crate) fn access(&self) -> StreamAccess<'_> {
        StreamAccess {
            socket: &self.socket,
            state: self.state.lock().unwrap_or_else(PoisonError::into_inner),
        }
    }
}

/// Returns the socket. Buffered bytes are lost, so this conversion is only for an unused stream.
impl From<FrameStream> for OwnedFd {
    fn from(stream: FrameStream) -> Self {
        stream.socket.into()
    }
}

impl AsFd for FrameStream {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

impl StreamAccess<'_> {
    /// Returns the next frame with a zeroed virtio header in front.
    ///
    /// # Errors
    ///
    /// Fails with [`io::ErrorKind::WouldBlock`] if no complete frame has arrived, and with another
    /// error if the connection is closed.
    pub(crate) fn next_frame(&mut self) -> io::Result<&[u8]> {
        let size = loop {
            match self.state.buffered_frame_size() {
                Ok(Some(size)) => break size,
                Ok(None) => self.read_more()?,
                Err(error) => return Err(self.close(error)),
            }
        };
        let state = &mut *self.state;
        let header = state.start.saturating_sub(HEADROOM);
        let frame = state.start.saturating_add(PREFIX_SIZE);
        state.start = frame.saturating_add(size);
        if let Some(header) = state.incoming.get_mut(header..frame) {
            header.fill(0);
        }
        Ok(state.incoming.get(header..state.start).unwrap_or_default())
    }

    /// Reads as many bytes as the buffer has room for.
    fn read_more(&mut self) -> io::Result<()> {
        if self.state.is_closed {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let state = &mut *self.state;
        state.make_room();
        let room = state.incoming.get_mut(state.end..).unwrap_or_default();
        let mut socket = self.socket;
        match socket.read(room) {
            Ok(0) => Err(self.close(io::ErrorKind::UnexpectedEof.into())),
            Ok(count) => {
                state.end = state.end.saturating_add(count);
                Ok(())
            }
            Err(error) if is_temporary(&error) => Err(error),
            Err(error) => Err(self.close(error)),
        }
    }

    /// Sends a frame that consists of `start` followed by the content of `rest`. `start` contains
    /// at least the whole virtio header, whose end is overwritten with the length prefix. If the
    /// socket accepts only part of the frame, the rest of it is kept and [`Self::flush`] sends it
    /// later.
    ///
    /// # Errors
    ///
    /// Fails if the frame has an invalid size, or if the connection is closed.
    pub(crate) fn send(&mut self, start: &mut [u8], rest: &mut IoBuffers) -> io::Result<()> {
        if !self.flush() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if self.state.is_closed {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let size = start.len().saturating_add(rest.size().as_usize());
        let size = size.saturating_sub(HEADER_SIZE);
        let prefix = u32::try_from(size).ok();
        let prefix = prefix.filter(|_| (MIN_FRAME_SIZE..=MAX_FRAME_SIZE).contains(&size));
        let head = start.get_mut(HEADROOM..).unwrap_or_default();
        let (Some(prefix), Some(place)) = (prefix, head.first_chunk_mut::<PREFIX_SIZE>()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        *place = prefix.to_be_bytes();
        let head = &*head;

        let sent = loop {
            match rest.write_after(head, self.socket) {
                Ok(sent) => break sent.as_usize(),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break 0,
                Err(error) => return Err(self.close(error)),
            }
        };
        if sent == PREFIX_SIZE.saturating_add(size) {
            return Ok(());
        }
        let state = &mut *self.state;
        state.outgoing.clear();
        state.flushed = 0;
        state.outgoing.extend(head.get(sent..).unwrap_or_default());
        let skipped = ByteSize::from_usize(sent.saturating_sub(head.len()));
        if let Err(error) = rest.append_to(skipped, &mut state.outgoing) {
            // The peer may have received the start of the frame, and the rest is lost.
            return Err(self.close(io::Error::other(error)));
        }
        // The socket reports that it is writable again only after a write would have blocked.
        self.flush();
        Ok(())
    }

    /// Sends the kept part of the last frame. Returns whether another frame can be sent.
    pub(crate) fn flush(&mut self) -> bool {
        loop {
            let state = &mut *self.state;
            let unsent = state.outgoing.get(state.flushed..).unwrap_or_default();
            if unsent.is_empty() || state.is_closed {
                return true;
            }
            let mut socket = self.socket;
            match socket.write(unsent) {
                Ok(count) => state.flushed = state.flushed.saturating_add(count),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return false,
                Err(error) => drop(self.close(error)),
            }
        }
    }

    /// Marks the connection as closed, and returns the error.
    fn close(&mut self, error: io::Error) -> io::Error {
        if !self.state.is_closed {
            log::warn!(
                "the guest has lost a network: the connection to the userspace network stack \
                 failed: {error}"
            );
            self.state.is_closed = true;
        }
        error
    }
}

impl StreamState {
    /// Returns the size of the next frame if all of it has arrived.
    fn buffered_frame_size(&self) -> io::Result<Option<usize>> {
        let received = self.incoming.get(self.start..self.end).unwrap_or_default();
        let Some((prefix, rest)) = received.split_first_chunk() else {
            return Ok(None);
        };
        let size = usize::try_from(u32::from_be_bytes(*prefix)).unwrap_or(usize::MAX);
        if !(MIN_FRAME_SIZE..=MAX_FRAME_SIZE).contains(&size) {
            let problem = format!("it announced a frame of {size} bytes");
            return Err(io::Error::new(io::ErrorKind::InvalidData, problem));
        }
        Ok((rest.len() >= size).then_some(size))
    }

    /// Moves a partial frame to the front of the buffer if the rest might not fit after it.
    fn make_room(&mut self) {
        let needed = PREFIX_SIZE.saturating_add(MAX_FRAME_SIZE);
        let is_empty = self.start == self.end;
        if is_empty || self.incoming.len().saturating_sub(self.start) < needed {
            self.incoming.copy_within(self.start..self.end, HEADROOM);
            self.end = self.end.saturating_sub(self.start).saturating_add(HEADROOM);
            self.start = HEADROOM;
        }
    }
}

/// Returns whether an operation can succeed later.
fn is_temporary(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
