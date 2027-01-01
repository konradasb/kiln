//! The exchange of requests and replies with the file server.
//!
//! Neither direction blocks. A transfer can therefore stop in the middle, and continues once the
//! socket has room or data again. The guest can change the content of its buffers at any time, but
//! not their addresses, because the chain is a copy.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use kiln_file_server::{
    ERROR_REPLY_SIZE, FrameHeader, MAX_REQUEST, REQUEST_HEADER_SIZE, ReplyHeader, io_error_reply,
};
use kiln_memory::{GuestMemory, IoBuffers};
use kiln_units::ByteSize;
use kiln_unix_socket::receive_with_available_files;
use kiln_virtio::{Buffers, Chain, QueueError};
use zerocopy::{FromZeros, IntoBytes};

use crate::open_files::{Closed, GrantedFile};

/// The progress of a transfer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Transfer {
    /// The transfer is complete.
    Done,
    /// The socket has no room or no data.
    Blocked,
}

/// A request, from its removal from a queue until its reply arrives.
#[derive(Debug)]
pub(crate) struct Request {
    /// The queue of the request.
    pub(crate) queue: usize,
    /// The buffers of the request and of the reply.
    pub(crate) chain: Chain,
    /// The handle of the file that the server is asked to pass, if any.
    pub(crate) wanted_file: Option<WantedFile>,
}

/// A file that the server is asked to pass.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WantedFile {
    /// The handle.
    pub(crate) handle: u64,
    /// Whether a later request closes the file. The handle can then belong to another file.
    pub(crate) is_closed: bool,
}

/// A reply, whose payload is in the buffers of its request.
#[derive(Debug)]
pub(crate) struct Reply {
    /// The request.
    pub(crate) request: Request,
    /// The size of the payload.
    pub(crate) size: u32,
    /// The attached file.
    pub(crate) file: Option<GrantedFile>,
}

/// A request that is being sent.
#[derive(Debug)]
struct Outgoing {
    /// The request.
    request: Request,
    /// The header of the frame.
    header: FrameHeader,
    /// The number of sent bytes, including the header.
    sent: usize,
}

/// All requests in flight between the queues and the file server.
#[derive(Debug)]
pub(crate) struct Exchange {
    /// The partially sent request.
    outgoing: Option<Outgoing>,
    /// The sent requests, oldest first. Replies arrive in the same order.
    in_flight: VecDeque<Request>,
    /// The header of the next reply.
    header: ReplyHeader,
    /// The number of received bytes of the next reply, including the header.
    received: usize,
    /// The first file that is attached to the next reply.
    files: Vec<OwnedFd>,
}

impl Exchange {
    /// Returns an exchange without requests.
    pub(crate) fn new() -> Self {
        Self {
            outgoing: None,
            in_flight: VecDeque::new(),
            header: ReplyHeader::new_zeroed(),
            received: 0,
            files: Vec::new(),
        }
    }

    /// Returns whether no request is in flight.
    pub(crate) fn is_idle(&self) -> bool {
        self.outgoing.is_none() && self.in_flight.is_empty()
    }

    /// Returns whether a request is partially sent. Another one cannot begin then.
    pub(crate) fn is_sending(&self) -> bool {
        self.outgoing.is_some()
    }

    /// Records that a request closes files, which earlier requests in flight may still receive.
    pub(crate) fn close_files(&mut self, closed: Closed) {
        let requests = self.in_flight.iter_mut();
        for wanted in requests.filter_map(|request| request.wanted_file.as_mut()) {
            wanted.is_closed |= closed.includes(wanted.handle);
        }
    }

    /// Starts to send a request.
    ///
    /// # Errors
    ///
    /// Fails if the request is too large, or a buffer is not in RAM. No byte has been sent in this
    /// case.
    pub(crate) fn begin(
        &mut self,
        memory: &GuestMemory,
        request: Request,
    ) -> Result<(), QueueError> {
        let (readable, writable) = (request.chain.readable(), request.chain.writable());
        io_buffers(memory, readable, 0)?;
        io_buffers(memory, writable, 0)?;
        let size = u32::try_from(readable.size().as_u64()).ok();
        let size = size.filter(|size| *size <= MAX_REQUEST);
        let size = size.ok_or(QueueError::BuffersTooShort {
            needed: readable.size(),
            size: ByteSize::from_bytes(MAX_REQUEST.into()),
        })?;
        // The buffer is larger than any reply.
        let capacity = u32::try_from(writable.size().as_u64()).unwrap_or(u32::MAX);
        let header = match request.wanted_file {
            Some(_) => FrameHeader::request_with_file(size, capacity),
            None => FrameHeader::request(size, capacity),
        };
        self.outgoing = Some(Outgoing {
            request,
            header,
            sent: 0,
        });
        Ok(())
    }

    /// Sends more of the current request, if any.
    ///
    /// # Errors
    ///
    /// Fails if the server has exited.
    pub(crate) fn send(
        &mut self,
        memory: &GuestMemory,
        socket: &UnixStream,
    ) -> io::Result<Transfer> {
        let Some(outgoing) = &mut self.outgoing else {
            return Ok(Transfer::Done);
        };
        let header = outgoing.header.as_bytes();
        let content = outgoing.request.chain.readable();
        let size = header.len().saturating_add(content.size().as_usize());
        while outgoing.sent < size {
            let rest_of_header = header.get(outgoing.sent..).unwrap_or_default();
            let skipped = outgoing.sent.saturating_sub(header.len());
            let mut content = io_buffers(memory, content, skipped).map_err(io::Error::other)?;
            let sent = if rest_of_header.is_empty() {
                content.write_to(socket)
            } else {
                content.write_after(rest_of_header, socket)
            };
            match sent {
                Ok(count) => outgoing.sent = outgoing.sent.saturating_add(count.as_usize()),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    return Ok(Transfer::Blocked);
                }
                Err(error) => return Err(error),
            }
        }
        let outgoing = self.outgoing.take();
        self.in_flight
            .extend(outgoing.map(|outgoing| outgoing.request));
        Ok(Transfer::Done)
    }

    /// Receives more of the next reply. Returns it once it is complete.
    ///
    /// # Errors
    ///
    /// Fails if the server has exited or violates the protocol.
    pub(crate) fn receive(
        &mut self,
        memory: &GuestMemory,
        mut socket: &UnixStream,
    ) -> io::Result<Option<Reply>> {
        let Some(request) = self.in_flight.front() else {
            return Ok(None);
        };
        let header_size = size_of::<ReplyHeader>();
        // No other reply can follow the only one. The device can therefore receive the payload
        // together with the header, although it does not know the size of the payload yet.
        let is_only = self.in_flight.len() == 1 && self.outgoing.is_none();
        loop {
            let received = if self.received == 0 && is_only && request.wanted_file.is_none() {
                let room = io_buffers(memory, request.chain.writable(), 0);
                let room = room.map_err(io::Error::other);
                let count = room?.read_after(self.header.as_mut_bytes(), socket);
                count.map(ByteSize::as_usize)
            } else if self.received < header_size {
                let room = self.header.as_mut_bytes().get_mut(self.received..);
                let room = room.unwrap_or_default();
                if request.wanted_file.is_some() {
                    let received = receive_with_available_files(socket, room, &mut self.files);
                    // A compromised server can attach many files to each byte. They would use up
                    // the descriptors of this process.
                    self.files.truncate(1);
                    received
                } else {
                    // This is faster. Linux also closes files that a compromised server attaches,
                    // but macOS leaves them open without a sign. They only harm this VM.
                    socket.read(room)
                }
            } else {
                let size = ByteSize::from_bytes(self.header.size.into());
                // A compromised server can send any size.
                let mut room = request.chain.writable();
                let room = room.take(size).map_err(io::Error::other)?;
                let skipped = self.received.saturating_sub(header_size);
                if skipped == size.as_usize() {
                    break;
                }
                if skipped > size.as_usize() {
                    return Err(io::Error::other("the file server sent more than the reply"));
                }
                let room = io_buffers(memory, room, skipped).map_err(io::Error::other);
                let count = room?.read_from(socket, &mut []);
                count.map(ByteSize::as_usize)
            };
            match received {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(count) => self.received = self.received.saturating_add(count),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(None),
                Err(error) => return Err(error),
            }
        }
        self.received = 0;
        let file = self.files.pop();
        let file = file.zip(self.header.grant());
        let request = self.in_flight.pop_front();
        Ok(request.map(|request| Reply {
            request,
            size: self.header.size,
            file: file.map(|(file, grant)| GrantedFile { file, grant }),
        }))
    }

    /// Removes the oldest request, because the server has exited and will not reply.
    pub(crate) fn abandon(&mut self) -> Option<Request> {
        self.received = 0;
        self.files.clear();
        let outgoing = || Some(self.outgoing.take()?.request);
        self.in_flight.pop_front().or_else(outgoing)
    }
}

/// Writes a reply with an I/O error, if the buffer is large enough. Returns the size of the reply.
///
/// # Errors
///
/// Fails if a buffer is not in RAM.
pub(crate) fn fail(memory: &GuestMemory, chain: &Chain) -> Result<u32, QueueError> {
    let size = ByteSize::from_usize(ERROR_REPLY_SIZE);
    if chain.writable().size() < size {
        return Ok(0);
    }
    let request: [u8; REQUEST_HEADER_SIZE] = chain.readable().read(memory)?;
    let reply = io_error_reply(&request);
    chain.writable().write(memory, &reply)?;
    Ok(u32::try_from(ERROR_REPLY_SIZE).unwrap_or(0))
}

/// Returns the buffers of a chain without the first `skipped` bytes, for a system call.
pub(crate) fn io_buffers(
    memory: &GuestMemory,
    mut buffers: Buffers<'_>,
    skipped: usize,
) -> Result<IoBuffers, QueueError> {
    buffers.take(ByteSize::from_usize(skipped))?;
    let mut list = IoBuffers::new(memory.clone());
    for part in buffers.parts() {
        list.push(part.address, part.size)?;
    }
    Ok(list)
}
