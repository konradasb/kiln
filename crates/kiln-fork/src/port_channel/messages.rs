//! Messages of the Mach kernel that consist only of rights.

use std::io::{self, ErrorKind};
use std::time::Duration;

use libc::{kern_return_t, mach_port_t};

use super::{SendRight, check};

/// The maximum number of rights in a message.
pub(super) const MAX_RIGHTS: usize = 8;

/// `MACH_MSG_TYPE_MOVE_SEND`: the message takes over a right to send.
const MOVE_SEND: u8 = 17;

/// `MACH_MSG_TYPE_COPY_SEND`: the kernel copies the right to send to the destination.
const COPY_SEND: u32 = 19;

/// `MACH_MSGH_BITS_COMPLEX`: the message contains rights.
const COMPLEX: u32 = 0x8000_0000;

/// `MACH_SEND_MSG`
const SEND_MESSAGE: i32 = 1;

/// `MACH_RCV_MSG`
const RECEIVE_MESSAGE: i32 = 2;

/// `MACH_SEND_TIMEOUT`
const SEND_TIMEOUT: i32 = 0x10;

/// `MACH_RCV_TIMEOUT`
const RECEIVE_TIMEOUT: i32 = 0x100;

/// `MACH_RCV_TIMED_OUT`
const TIMED_OUT: kern_return_t = 0x1000_4003;

/// `MACH_SEND_TIMED_OUT`
const SEND_TIMED_OUT: kern_return_t = 0x1000_0004;

/// The size of the information that the kernel can add to a received message.
const TRAILER_SIZE: usize = 128;

/// A right in a message: `mach_msg_port_descriptor_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct RightInMessage {
    /// The name of the right.
    name: mach_port_t,
    /// Unused.
    padding: u32,
    /// Unused.
    more_padding: u16,
    /// What the kernel does with the right.
    disposition: u8,
    /// `MACH_MSG_PORT_DESCRIPTOR`, which is zero.
    kind: u8,
}

/// A message: `mach_msg_header_t` and `mach_msg_body_t`, followed by the rights.
#[repr(C)]
#[derive(Debug)]
struct Message {
    /// The properties of the message.
    bits: u32,
    /// The size of the message in bytes.
    size: u32,
    /// The destination.
    remote_port: mach_port_t,
    /// The port for an answer, which is unused.
    local_port: mach_port_t,
    /// Unused.
    voucher_port: mach_port_t,
    /// A number that the receiver can use.
    id: i32,
    /// The number of rights.
    right_count: u32,
    /// The rights.
    rights: [RightInMessage; MAX_RIGHTS],
    /// Room for the trailer of the kernel, which is not part of a sent message.
    trailer: [u8; TRAILER_SIZE],
}

/// The size of a message without rights.
const EMPTY_SIZE: usize = 28;

/// The size of a right in a message.
const RIGHT_SIZE: usize = size_of::<RightInMessage>();

const _: () = assert!(RIGHT_SIZE == 12);
const _: () = assert!(size_of::<Message>() == EMPTY_SIZE + MAX_RIGHTS * RIGHT_SIZE + TRAILER_SIZE);

// SAFETY: these are the declarations in `mach/message.h`.
unsafe extern "C" {
    fn mach_msg(
        message: *mut Message,
        options: i32,
        send_size: u32,
        receive_limit: u32,
        receive_name: mach_port_t,
        timeout_ms: u32,
        notify: mach_port_t,
    ) -> kern_return_t;

    fn mach_msg_destroy(message: *mut Message);
}

impl Message {
    /// Returns a message without content.
    fn new() -> Self {
        Self {
            bits: 0,
            size: 0,
            remote_port: 0,
            local_port: 0,
            voucher_port: 0,
            id: 0,
            right_count: 0,
            rights: [RightInMessage::default(); MAX_RIGHTS],
            trailer: [0; TRAILER_SIZE],
        }
    }

    /// Returns the rights of a received message, or `None` if it contains anything else.
    fn rights(&self) -> Option<&[RightInMessage]> {
        let count = usize::try_from(self.right_count).ok()?;
        let rights = self.rights.get(..count)?;
        let size = count.checked_mul(RIGHT_SIZE)?.checked_add(EMPTY_SIZE)?;
        let is_complete = self.bits & COMPLEX != 0 && usize::try_from(self.size) == Ok(size);
        // The kernel reports each right with the way in which this process received it.
        let are_rights = |right: &RightInMessage| {
            (right.kind, right.disposition) == (0, MOVE_SEND) && right.name != 0
        };
        (is_complete && rights.iter().all(are_rights)).then_some(rights)
    }
}

/// Converts a size, which is at most that of a [`Message`].
fn as_message_size(size: usize) -> io::Result<u32> {
    u32::try_from(size).map_err(io::Error::other)
}

/// Sends these rights to a port. Waits at most for `timeout` if the queue of the receiver is full.
pub(super) fn send(port: mach_port_t, rights: Vec<SendRight>, timeout: Duration) -> io::Result<()> {
    if rights.len() > MAX_RIGHTS {
        return Err(ErrorKind::InvalidInput.into());
    }
    let size = rights.len().saturating_mul(RIGHT_SIZE);
    let size = as_message_size(size.saturating_add(EMPTY_SIZE))?;
    let mut message = Message {
        bits: COMPLEX | COPY_SEND,
        size,
        remote_port: port,
        right_count: as_message_size(rights.len())?,
        ..Message::new()
    };
    for (place, right) in message.rights.iter_mut().zip(&rights) {
        (place.name, place.disposition) = (right.name(), MOVE_SEND);
    }
    let timeout_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: the message has `size` initialised bytes. This process owns the rights in it, and the
    // right to send to the port.
    let result = unsafe {
        let options = SEND_MESSAGE | SEND_TIMEOUT;
        mach_msg(&raw mut message, options, size, 0, 0, timeout_ms, 0)
    };
    let is_too_late = result == SEND_TIMED_OUT;
    if !is_too_late {
        check("send a message", result)?;
    }
    // The rights belong to the message now. After other errors, they remain with this process.
    rights.into_iter().for_each(std::mem::forget);
    if is_too_late {
        // SAFETY: the kernel has returned the message with its rights, possibly under other names.
        unsafe { mach_msg_destroy(&raw mut message) };
        return Err(ErrorKind::TimedOut.into());
    }
    Ok(())
}

/// Returns the rights in the next message to a port, for which it waits at most for `timeout`.
pub(super) fn receive(port: mach_port_t, timeout: Duration) -> io::Result<Vec<SendRight>> {
    let mut message = Message::new();
    let limit = as_message_size(size_of::<Message>())?;
    let timeout_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: the kernel writes at most `limit` bytes, and discards a larger message.
    let result = unsafe {
        let options = RECEIVE_MESSAGE | RECEIVE_TIMEOUT;
        mach_msg(&raw mut message, options, 0, limit, port, timeout_ms, 0)
    };
    if result == TIMED_OUT {
        return Err(ErrorKind::TimedOut.into());
    }
    check("receive a message", result)?;
    let Some(rights) = message.rights() else {
        // SAFETY: the kernel has written the message, whose rights nothing uses.
        unsafe { mach_msg_destroy(&raw mut message) };
        return Err(ErrorKind::InvalidData.into());
    };
    // SAFETY: the message has transferred one right to send with each name to this process.
    let rights = rights
        .iter()
        .map(|right| unsafe { SendRight::from_name(right.name) });
    Ok(rights.collect())
}
