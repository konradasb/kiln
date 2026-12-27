//! Client for netlink, the protocol for the network configuration of the kernel. A message contains
//! attributes. An attribute has a type, and a value or nested attributes.
//!
//! The programs `ip` and `nft` use the same protocol. Kiln does not run them, because a host may
//! not have them, and because a table is owned by the process that has created it.

use std::io::{self, ErrorKind};
use std::net::Ipv4Addr;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::Duration;

use rustix::net::sockopt::{Timeout, set_socket_timeout};
use rustix::net::{
    AddressFamily, Protocol, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send, socket_with,
};

/// The timeout for a response of the kernel, which normally arrives immediately.
const PATIENCE: Duration = Duration::from_secs(5);

/// The maximum size of a response. The largest responses describe an interface, with about 2 KiB.
const ANSWER_SIZE: usize = 32 << 10;

/// The size of a message header: length, type, flags, sequence number and sender.
const HEADER_SIZE: usize = 16;

/// The size of an attribute header: length and type.
const ATTRIBUTE_HEADER_SIZE: usize = 4;

/// The alignment of headers and attributes.
const ALIGNMENT: usize = 4;

/// The type of a message with the result of a request: `NLMSG_ERROR`.
const RESULT: u16 = 2;

/// The flag of a request: `NLM_F_REQUEST`.
const REQUEST: u16 = 1;

/// The flag that requests a result: `NLM_F_ACK`.
const WITH_RESULT: u16 = 4;

/// Creates an object, and fails if it exists: `NLM_F_CREATE | NLM_F_EXCL`.
pub(crate) const CREATE: u16 = 0x400 | 0x200;

/// Appends an object to a list: `NLM_F_CREATE | NLM_F_APPEND`.
pub(crate) const APPEND: u16 = 0x400 | 0x800;

/// The flag of an attribute with nested attributes: `NLA_F_NESTED`.
const NESTED: u16 = 1 << 15;

/// A sequence of encoded attributes.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Attributes(Vec<u8>);

impl Attributes {
    /// Adds an attribute.
    pub(crate) fn with(mut self, kind: u16, value: &[u8]) -> Self {
        // All attributes of this crate are much smaller than 64 KiB.
        let size = u16::try_from(ATTRIBUTE_HEADER_SIZE + value.len()).unwrap_or(u16::MAX);
        self.0.extend(size.to_ne_bytes());
        self.0.extend(kind.to_ne_bytes());
        self.0.extend(value);
        align(&mut self.0);
        self
    }

    /// Adds a null-terminated string.
    pub(crate) fn with_text(self, kind: u16, text: &str) -> Self {
        self.with(kind, &[text.as_bytes(), &[0]].concat())
    }

    /// Adds an IPv4 address.
    pub(crate) fn with_address(self, kind: u16, address: Ipv4Addr) -> Self {
        self.with(kind, &address.octets())
    }

    /// Adds an attribute with nested attributes.
    pub(crate) fn with_nested(self, kind: u16, attributes: &Self) -> Self {
        self.with(kind | NESTED, &attributes.0)
    }

    /// Returns the encoded attributes, preceded by `start`, a header specific to the message type.
    pub(crate) fn after(&self, start: &[u8]) -> Vec<u8> {
        [start, &self.0].concat()
    }
}

/// Adds padding up to the next aligned position.
fn align(bytes: &mut Vec<u8>) {
    bytes.resize(bytes.len().next_multiple_of(ALIGNMENT), 0);
}

/// Returns the value of the first attribute of type `wanted` in `bytes`.
pub(crate) fn attribute(mut bytes: &[u8], wanted: u16) -> Option<&[u8]> {
    loop {
        let (&[size_low, size_high, kind_low, kind_high], _) = bytes.split_first_chunk()?;
        let size = usize::from(u16::from_ne_bytes([size_low, size_high]));
        let kind = u16::from_ne_bytes([kind_low, kind_high]);
        let value = bytes.get(ATTRIBUTE_HEADER_SIZE..size)?;
        if kind & !NESTED == wanted {
            return Some(value);
        }
        bytes = bytes.get(size.next_multiple_of(ALIGNMENT)..)?;
    }
}

/// A message to the kernel.
#[derive(Clone, Debug)]
pub(crate) struct Message {
    /// The message type.
    pub(crate) kind: u16,
    /// [`CREATE`], [`APPEND`] or zero.
    pub(crate) flags: u16,
    /// The content after the header.
    pub(crate) content: Vec<u8>,
}

impl Message {
    /// Encodes the message. The response contains the same sequence number.
    fn to_bytes(&self, flags: u16, number: u32) -> Vec<u8> {
        // All messages of this crate are much smaller than 4 GiB.
        let size = u32::try_from(HEADER_SIZE + self.content.len()).unwrap_or(u32::MAX);
        let mut bytes = Vec::with_capacity(HEADER_SIZE + self.content.len());
        bytes.extend(size.to_ne_bytes());
        bytes.extend(self.kind.to_ne_bytes());
        bytes.extend((self.flags | flags).to_ne_bytes());
        bytes.extend(number.to_ne_bytes());
        // The kernel fills in the sender.
        bytes.extend([0; 4]);
        bytes.extend(&self.content);
        align(&mut bytes);
        bytes
    }
}

/// A message from the kernel.
#[derive(Debug, Eq, PartialEq)]
struct Answer<'bytes> {
    /// The message type.
    kind: u16,
    /// The sequence number of the request.
    number: u32,
    /// The content after the header.
    content: &'bytes [u8],
}

impl<'bytes> Answer<'bytes> {
    /// Parses the first message in `bytes`, and returns it with the remaining bytes.
    fn split_from(bytes: &'bytes [u8]) -> Option<(Self, &'bytes [u8])> {
        let (header, _) = bytes.split_first_chunk::<HEADER_SIZE>()?;
        let number = |start: usize| -> Option<u32> {
            let bytes = header.get(start..)?.first_chunk()?;
            Some(u32::from_ne_bytes(*bytes))
        };
        let size = usize::try_from(number(0)?).ok()?;
        let answer = Self {
            kind: u16::from_ne_bytes([header[4], header[5]]),
            number: number(8)?,
            content: bytes.get(HEADER_SIZE..size)?,
        };
        let rest = bytes.get(size.next_multiple_of(ALIGNMENT)..);
        Some((answer, rest.unwrap_or_default()))
    }

    /// Returns the result of the request, if this message contains one.
    fn result(&self) -> Option<io::Result<()>> {
        let code = self.content.first_chunk().filter(|_| self.kind == RESULT)?;
        Some(match i32::from_ne_bytes(*code) {
            0 => Ok(()),
            code => Err(io::Error::from_raw_os_error(code.wrapping_neg())),
        })
    }
}

/// A netlink socket. It belongs to the network namespace in which it was opened.
#[derive(Debug)]
pub(crate) struct NetlinkSocket {
    /// The socket.
    socket: OwnedFd,
    /// The sequence number of the last message.
    last_number: u32,
}

impl From<NetlinkSocket> for OwnedFd {
    fn from(socket: NetlinkSocket) -> Self {
        socket.socket
    }
}

impl AsFd for NetlinkSocket {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

impl NetlinkSocket {
    /// Opens a socket for a netlink protocol.
    pub(crate) fn open(protocol: Option<Protocol>) -> io::Result<Self> {
        let socket = socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::CLOEXEC,
            protocol,
        )?;
        set_socket_timeout(&socket, Timeout::Recv, Some(PATIENCE))?;
        Ok(Self {
            socket,
            last_number: 0,
        })
    }

    /// Returns the next sequence number.
    fn next_number(&mut self) -> u32 {
        self.last_number = self.last_number.wrapping_add(1);
        self.last_number
    }

    /// Sends a request, and waits for its result.
    pub(crate) fn request(&mut self, message: &Message) -> io::Result<()> {
        self.request_all(None, std::slice::from_ref(message), None)
    }

    /// Sends several requests, and waits for their results. Netfilter requires a message at the
    /// start and at the end of a batch, and applies either all requests of the batch or none. These
    /// two messages receive no result.
    pub(crate) fn request_all(
        &mut self,
        first: Option<&Message>,
        messages: &[Message],
        last: Option<&Message>,
    ) -> io::Result<()> {
        let mut bytes = Vec::new();
        if let Some(first) = first {
            bytes.extend(first.to_bytes(REQUEST, self.next_number()));
        }
        for message in messages {
            bytes.extend(message.to_bytes(REQUEST | WITH_RESULT, self.next_number()));
        }
        if let Some(last) = last {
            bytes.extend(last.to_bytes(REQUEST, self.next_number()));
        }
        self.send(&bytes)?;
        let mut missing = messages.len();
        while missing > 0 {
            let answers = self.receive()?;
            let mut rest = &answers[..];
            while let Some((answer, others)) = Answer::split_from(rest) {
                if let Some(result) = answer.result() {
                    result?;
                    missing = missing.saturating_sub(1);
                }
                rest = others;
            }
        }
        Ok(())
    }

    /// Sends a query, and returns the content of the response.
    pub(crate) fn ask(&mut self, message: &Message) -> io::Result<Vec<u8>> {
        let number = self.next_number();
        self.send(&message.to_bytes(REQUEST, number))?;
        let answers = self.receive()?;
        let answer = Answer::split_from(&answers).map(|(answer, _)| answer);
        let answer = answer.filter(|answer| answer.number == number);
        let answer = answer.ok_or(ErrorKind::InvalidData)?;
        answer.result().transpose()?;
        Ok(answer.content.to_owned())
    }

    /// Sends encoded messages.
    fn send(&self, bytes: &[u8]) -> io::Result<()> {
        // A datagram is never sent partially.
        send(&self.socket, bytes, SendFlags::empty())?;
        Ok(())
    }

    /// Receives the next messages from the kernel.
    fn receive(&self) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; ANSWER_SIZE];
        let (size, _) = recv(&self.socket, &mut bytes[..], RecvFlags::empty())?;
        bytes.truncate(size);
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests;
