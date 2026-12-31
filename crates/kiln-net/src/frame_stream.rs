//! Ethernet frames over a stream socket, each preceded by its length. The format of the length
//! depends on the userspace network stack of the system: passt on Linux, and gvproxy on macOS. The
//! module `prefix` has a variant for each.
//!
//! A stream does not preserve frame boundaries: a read can end within a frame, and a write can
//! accept only part of one. Both partial frames are kept here and not in the task of a device
//! session. A paused or saved VM starts a new session on the same socket, and a lost partial frame
//! would corrupt everything after it.
//!
//! The length prefix takes the place of the last bytes of the virtio header. Frames can
//! therefore be handed over in both directions without moving them.

#[cfg_attr(not(target_os = "linux"), path = "frame_stream/short_prefix.rs")]
mod prefix;

use std::io::{self, Read, Write};
use std::net::Ipv4Addr;
use std::ops::Range;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kiln_memory::IoBuffers;
use kiln_units::{ByteSize, MacAddress};

use prefix::{MAX_FRAME_SIZE, PREFIX_SIZE, size_from, to_prefix};

/// The size of the virtio header.
const HEADER_SIZE: usize = 12;

/// The size of the part of the virtio header that precedes the length prefix.
const HEADROOM: usize = HEADER_SIZE - PREFIX_SIZE;

/// The size of an Ethernet header, and so of the smallest valid frame.
const MIN_FRAME_SIZE: usize = 14;

/// The size of the receive buffer. One read can return many small frames.
const BUFFER_SIZE: usize = 128 << 10;

/// The MAC address that asks whether the peer is ready. It is a locally administered one.
const PROBE: [u8; 6] = [2, 0, 0, 0, 0, 1];

/// The place of the sender's MAC address in a frame that starts with a virtio header.
const SENDER: Range<usize> = HEADER_SIZE + 6..HEADER_SIZE + 12;

/// The maximum number of MAC addresses from which a guest can send. gvproxy stores each of them
/// until it ends, so a hostile guest could otherwise exhaust the memory of the host.
const MAX_SENDERS: usize = 64;

/// The offset of the type of a frame, which an ARP packet follows.
const TYPE_START: usize = 12;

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
    /// The MAC addresses from which the guest has sent, at most [`MAX_SENDERS`]. A reset of the
    /// device does not clear them, because the peer does not notice it.
    senders: Vec<[u8; 6]>,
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
                senders: Vec::new(),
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
        self.request_address(guest.octets(), address, address)
    }

    /// Waits until the peer answers an ARP request for this address of its own. The peer has then
    /// finished its start. Must be called before the stream has a guest.
    ///
    /// This reads nothing after the answer, so the socket can be passed to another process.
    ///
    /// # Errors
    ///
    /// Fails if the peer closes the connection, or if it sends nothing for the whole timeout.
    pub fn wait_for_peer(&self, address: Ipv4Addr, timeout: Duration) -> io::Result<()> {
        self.request_address(PROBE, Ipv4Addr::UNSPECIFIED, address)?;
        self.socket.set_nonblocking(false)?;
        self.socket.set_read_timeout(Some(timeout))?;
        let mut socket = &self.socket;
        loop {
            let mut prefix = [0; PREFIX_SIZE];
            socket.read_exact(&mut prefix)?;
            let mut frame = vec![0; frame_size(prefix)?];
            socket.read_exact(&mut frame)?;
            if is_answer(&frame, address) {
                return self.socket.set_nonblocking(true);
            }
        }
    }

    /// Sends an ARP request for `target` from a station with these addresses.
    fn request_address(
        &self,
        station: [u8; 6],
        address: Ipv4Addr,
        target: Ipv4Addr,
    ) -> io::Result<()> {
        let frame = [
            &[0xff; 6][..],
            &station,
            // An ARP request for IPv4 over Ethernet.
            &[8, 6, 0, 1, 8, 0, 6, 4, 0, 1],
            &station,
            &address.octets(),
            &[0; 6],
            &target.octets(),
        ]
        .concat();
        let prefix = to_prefix(frame.len()).unwrap_or_default();
        let mut socket = &self.socket;
        socket.write_all(&[&prefix[..], &frame].concat())
    }

    /// Returns exclusive access to the stream.
    pub(crate) fn access(&self) -> StreamAccess<'_> {
        StreamAccess {
            socket: &self.socket,
            state: self.state.lock().unwrap_or_else(PoisonError::into_inner),
        }
    }
}

/// Returns the socket. Buffered bytes are lost, so this conversion is only for a stream that has
/// not had a guest.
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
    /// at least the virtio header, whose end is overwritten with the length prefix, and the two MAC
    /// addresses. If the socket accepts only part of the frame, the rest of it is kept and
    /// [`Self::flush`] sends it later.
    ///
    /// # Errors
    ///
    /// Fails if the frame has an invalid size, if the guest sends from too many MAC addresses, or
    /// if the connection is closed.
    pub(crate) fn send(&mut self, start: &mut [u8], rest: &mut IoBuffers) -> io::Result<()> {
        if !self.flush() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if self.state.is_closed {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let size = start.len().saturating_add(rest.size().as_usize());
        let size = size.saturating_sub(HEADER_SIZE);
        let prefix = to_prefix(size);
        let prefix = prefix.filter(|_| (MIN_FRAME_SIZE..=MAX_FRAME_SIZE).contains(&size));
        let sender = start.get(SENDER).and_then(<[u8]>::first_chunk).copied();
        let head = start.get_mut(HEADROOM..).unwrap_or_default();
        let place = head.first_chunk_mut::<PREFIX_SIZE>();
        let (Some(prefix), Some(place), Some(sender)) = (prefix, place, sender) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        if !self.state.accepts(sender) {
            return Err(io::Error::other(
                "the guest sends from too many MAC addresses",
            ));
        }
        *place = prefix;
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
    /// Returns whether the guest can send from this MAC address, and stores it.
    fn accepts(&mut self, sender: [u8; 6]) -> bool {
        if self.senders.contains(&sender) {
            return true;
        }
        let has_room = self.senders.len() < MAX_SENDERS;
        if has_room {
            self.senders.push(sender);
        }
        has_room
    }

    /// Returns the size of the next frame if all of it has arrived.
    fn buffered_frame_size(&self) -> io::Result<Option<usize>> {
        let received = self.incoming.get(self.start..self.end).unwrap_or_default();
        let Some((prefix, rest)) = received.split_first_chunk() else {
            return Ok(None);
        };
        let size = frame_size(*prefix)?;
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

/// Returns the size of the frame that follows a prefix, if it is valid.
fn frame_size(prefix: [u8; PREFIX_SIZE]) -> io::Result<usize> {
    let size = size_from(prefix);
    if (MIN_FRAME_SIZE..=MAX_FRAME_SIZE).contains(&size) {
        return Ok(size);
    }
    let problem = format!("it announced a frame of {size} bytes");
    Err(io::Error::new(io::ErrorKind::InvalidData, problem))
}

/// Returns whether a frame is an ARP response with this address of its sender.
fn is_answer(frame: &[u8], address: Ipv4Addr) -> bool {
    // The type of the frame, and an ARP response for IPv4 over Ethernet.
    let start = [8, 6, 0, 1, 8, 0, 6, 4, 0, 2];
    let packet = frame.get(TYPE_START..).unwrap_or_default();
    // The MAC address of the sender precedes its IPv4 address.
    packet.starts_with(&start) && packet.get(16..20) == Some(&address.octets())
}

/// Returns whether an operation can succeed later.
fn is_temporary(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

#[cfg(test)]
mod tests;
