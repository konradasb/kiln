//! A connection between a guest socket and a host socket.
//!
//! Flow control uses credits: each side announces its free buffer space in every packet, and the
//! other side must not send more. Data of the guest is written directly to the host socket, and
//! buffered only if this socket is full. Data of the host is read from the socket only when the
//! guest has credit, so it needs no buffer.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use kiln_memory::{GuestMemory, IoBuffers};
use kiln_units::ByteSize;
use kiln_unix_socket::has_hung_up;
use kiln_virtio::{Buffers, QueueError};

use crate::greeting::{self, Refusal};
use crate::packet::{Credit, Header, NO_MORE_RECEIVED, NO_MORE_SENT, Operation, Ports};

/// The size of the buffer for guest data, per connection.
const BUFFER_SIZE: u32 = 64 * 1024;

/// The amount of forwarded data after which the guest receives a credit update, if no other packet
/// announces the credit earlier.
const UNTOLD_LIMIT: u32 = BUFFER_SIZE / 2;

/// The shutdown flags for both directions.
const NOTHING_MORE: u32 = NO_MORE_RECEIVED | NO_MORE_SENT;

/// The state of the guest side.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GuestEnd {
    /// The guest has not answered the connection request yet.
    Asked,
    /// The guest is connected.
    Connected,
    /// The guest has closed the connection, but buffered data remains for the host socket.
    Gone,
}

/// The state of the direction to the host program.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HostInput {
    /// The host socket accepts data.
    Open,
    /// The shutdown of the guest was forwarded to the host socket. The shutdown causes an event on
    /// this socket, so repeating it for each event would create an endless loop.
    Ended,
    /// The host program has closed its socket, but its last data may still be unread. Data of the
    /// guest is discarded.
    Refused,
}

/// The next action for a connection after an event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub(crate) enum Verdict {
    /// Keep the connection.
    Keep,
    /// Remove the connection, and send a reset to the guest.
    Reset,
    /// Remove the connection without a message to the guest.
    Forget,
}

/// The next packet of a connection for the guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Next {
    /// A packet with its operation, flags and data size.
    Packet(Operation, u32, u32),
    /// No packet at present.
    Nothing,
    /// The host socket failed, so the connection must be removed.
    Failed,
}

/// The state of a connection.
#[derive(Debug)]
pub(crate) struct Connection {
    /// The host socket, in non-blocking mode.
    stream: Arc<UnixStream>,
    /// The ports of both sides.
    ports: Ports,
    /// The state of the guest side.
    guest: GuestEnd,
    /// The first packet of the connection, until it is sent.
    opening: Option<Operation>,
    /// The directions that the guest has shut down.
    guest_shutdown: u32,
    /// The state of the direction to the host program.
    host_input: HostInput,
    /// The directions that the host program has shut down.
    host_shutdown: u32,
    /// The part of `host_shutdown` that was announced to the guest.
    told_shutdown: u32,
    /// Guest data that the host socket has not accepted yet.
    unwritten: VecDeque<u8>,
    /// The number of bytes from the guest, modulo 2^32.
    received: u32,
    /// The number of bytes that the host socket accepted, modulo 2^32.
    forwarded: u32,
    /// The value of `forwarded` in the last credit announcement.
    told_forwarded: u32,
    /// The number of bytes sent to the guest, modulo 2^32.
    sent: u32,
    /// The last credit announcement of the guest.
    guest_credit: Credit,
    /// Whether a credit request was sent since the guest last had credit.
    has_asked_for_credit: bool,
    /// Whether the guest has requested a credit update.
    owes_credit: bool,
}

impl Connection {
    /// Creates a connection that a host program requested.
    pub(crate) fn from_host(stream: Arc<UnixStream>, ports: Ports) -> Self {
        Self::new(stream, ports, GuestEnd::Asked, Operation::Request)
    }

    /// Creates a connection that the guest requested with this packet.
    pub(crate) fn from_guest(stream: Arc<UnixStream>, request: &Header) -> Self {
        let ports = request.ports_from_guest();
        Self {
            guest_credit: request.credit(),
            ..Self::new(stream, ports, GuestEnd::Connected, Operation::Response)
        }
    }

    /// Creates a connection whose first packet to the guest is `opening`.
    fn new(stream: Arc<UnixStream>, ports: Ports, guest: GuestEnd, opening: Operation) -> Self {
        Self {
            stream,
            ports,
            guest,
            opening: Some(opening),
            guest_shutdown: 0,
            host_input: HostInput::Open,
            host_shutdown: 0,
            told_shutdown: 0,
            unwritten: VecDeque::new(),
            received: 0,
            forwarded: 0,
            told_forwarded: 0,
            sent: 0,
            guest_credit: Credit::default(),
            has_asked_for_credit: false,
            owes_credit: false,
        }
    }

    /// Returns the ports.
    pub(crate) fn ports(&self) -> Ports {
        self.ports
    }

    /// Returns whether the guest has already closed the connection.
    pub(crate) fn is_gone_for_guest(&self) -> bool {
        self.guest == GuestEnd::Gone
    }

    /// Returns the credit of the host. The caller must send it to the guest.
    pub(crate) fn tell_credit(&mut self) -> Credit {
        self.told_forwarded = self.forwarded;
        self.owes_credit = false;
        Credit {
            allocated: BUFFER_SIZE,
            forwarded: self.forwarded,
        }
    }

    /// Processes a packet from the guest. `data` is the payload after the header.
    ///
    /// # Errors
    ///
    /// Fails if the data is not in RAM.
    pub(crate) fn take_packet(
        &mut self,
        header: &Header,
        data: Buffers<'_>,
        memory: &GuestMemory,
        list: &mut IoBuffers,
    ) -> Result<Verdict, QueueError> {
        self.guest_credit = header.credit();
        Ok(match header.operation() {
            Some(Operation::Response) if self.guest == GuestEnd::Asked => {
                self.guest = GuestEnd::Connected;
                match greeting::welcome(&self.stream) {
                    Ok(()) => Verdict::Keep,
                    Err(_) => Verdict::Reset,
                }
            }
            Some(Operation::Reset) => self.end_by_guest(),
            _ if self.guest != GuestEnd::Connected => Verdict::Reset,
            Some(Operation::Data) => return self.take_data(data, memory, list),
            Some(Operation::Shutdown) => {
                self.guest_shutdown |= header.flags & NOTHING_MORE;
                if self.guest_shutdown & NO_MORE_RECEIVED != 0 {
                    // This call fails only if the host program has closed its socket.
                    let _ = self.stream.shutdown(Shutdown::Read);
                }
                self.flush()
            }
            Some(Operation::CreditUpdate) => Verdict::Keep,
            Some(Operation::CreditRequest) => {
                self.owes_credit = true;
                Verdict::Keep
            }
            Some(Operation::Request | Operation::Response) | None => Verdict::Reset,
        })
    }

    /// Processes a reset from the guest.
    fn end_by_guest(&mut self) -> Verdict {
        if self.guest == GuestEnd::Asked {
            greeting::refuse(&self.stream, Refusal::PortClosed);
        }
        // After a close, Linux waits only a few seconds for a slow host before it sends a reset.
        // The host program must still receive the data that was sent before.
        if self.guest_shutdown & NO_MORE_SENT != 0 && !self.unwritten.is_empty() {
            self.guest = GuestEnd::Gone;
            return Verdict::Keep;
        }
        Verdict::Forget
    }

    /// Forwards guest data to the host socket.
    fn take_data(
        &mut self,
        mut data: Buffers<'_>,
        memory: &GuestMemory,
        list: &mut IoBuffers,
    ) -> Result<Verdict, QueueError> {
        let size = u32::try_from(data.size().as_u64()).unwrap_or(u32::MAX);
        let used = self.received.wrapping_sub(self.forwarded);
        let has_room = size <= BUFFER_SIZE.saturating_sub(used);
        if !has_room || self.guest_shutdown & NO_MORE_SENT != 0 {
            return Ok(Verdict::Reset);
        }
        self.received = self.received.wrapping_add(size);
        if self.host_input == HostInput::Refused {
            return Ok(self.discard_data());
        }
        if self.unwritten.is_empty() && size > 0 {
            list.clear();
            for part in data.parts() {
                list.push(part.address, part.size)?;
            }
            let written = without_waiting(|| list.write_to(&self.stream));
            list.clear();
            match written {
                Ok(written) => {
                    data.take(written)?;
                    self.count_forwarded(written);
                }
                Err(_) => return Ok(self.discard_data()),
            }
        }
        for part in data.parts() {
            let mut bytes = vec![0; part.size.as_usize()];
            memory.read_bytes(part.address, &mut bytes)?;
            if memory.check_content().is_err() {
                return Ok(Verdict::Reset);
            }
            self.unwritten.extend(bytes);
        }
        Ok(self.flush())
    }

    /// Writes buffered data to the host socket, until the buffer is empty or the socket is full.
    /// The caller calls this function after each event of the socket.
    ///
    /// The connection ends if the host program is gone before the guest has answered. A guest that
    /// hangs never answers, and such connections would otherwise use up all places.
    pub(crate) fn flush(&mut self) -> Verdict {
        if self.guest == GuestEnd::Asked && has_hung_up(&self.stream) {
            return if self.opening.is_some() {
                // The guest does not know the connection.
                Verdict::Forget
            } else {
                Verdict::Reset
            };
        }
        while !self.unwritten.is_empty() {
            let (front, _) = self.unwritten.as_slices();
            let written =
                without_waiting(|| (&*self.stream).write(front).map(ByteSize::from_usize));
            match written {
                Ok(ByteSize::ZERO) => return Verdict::Keep,
                Ok(written) => {
                    self.unwritten.drain(..written.as_usize());
                    self.count_forwarded(written);
                }
                Err(_) if self.guest == GuestEnd::Gone => return Verdict::Forget,
                Err(_) => return self.discard_data(),
            }
        }
        if self.guest == GuestEnd::Gone {
            return Verdict::Forget;
        }
        if self.guest_shutdown & NO_MORE_SENT != 0 && self.host_input == HostInput::Open {
            self.host_input = HostInput::Ended;
            // This call fails only if the host program has closed its socket.
            let _ = self.stream.shutdown(Shutdown::Write);
        }
        if self.guest_shutdown == NOTHING_MORE {
            Verdict::Reset
        } else {
            Verdict::Keep
        }
    }

    /// Discards guest data that the host socket cannot accept any more. The guest must still
    /// receive what the host program sent before it closed the socket, so the connection only ends
    /// if nothing can be left.
    fn discard_data(&mut self) -> Verdict {
        if self.host_shutdown != 0 || self.guest_shutdown & NO_MORE_RECEIVED != 0 {
            return Verdict::Reset;
        }
        self.host_input = HostInput::Refused;
        self.unwritten.clear();
        self.forwarded = self.received;
        Verdict::Keep
    }

    /// Records the number of bytes that the host socket accepted.
    fn count_forwarded(&mut self, size: ByteSize) {
        // The conversion cannot fail, because the credit limits the size.
        let size = u32::try_from(size.as_u64()).unwrap_or(0);
        self.forwarded = self.forwarded.wrapping_add(size);
    }

    /// Determines the next packet for the guest. Data is read directly into `room`.
    ///
    /// # Errors
    ///
    /// Fails if `room` is not in RAM.
    pub(crate) fn next(
        &mut self,
        room: Buffers<'_>,
        list: &mut IoBuffers,
    ) -> Result<Next, QueueError> {
        if let Some(opening) = self.opening.take() {
            return Ok(Next::Packet(opening, 0, 0));
        }
        if self.guest != GuestEnd::Connected {
            return Ok(Next::Nothing);
        }
        if self.host_shutdown == 0 && self.guest_shutdown & NO_MORE_RECEIVED == 0 {
            match self.read_data(room, list)? {
                Next::Nothing => {}
                next => return Ok(next),
            }
        }
        if self.host_shutdown == NO_MORE_SENT && has_hung_up(&self.stream) {
            self.host_shutdown = NOTHING_MORE;
        }
        if self.host_shutdown != self.told_shutdown {
            self.told_shutdown = self.host_shutdown;
            return Ok(Next::Packet(Operation::Shutdown, self.host_shutdown, 0));
        }
        let untold = self.forwarded.wrapping_sub(self.told_forwarded);
        if self.owes_credit || untold >= UNTOLD_LIMIT {
            return Ok(Next::Packet(Operation::CreditUpdate, 0, 0));
        }
        Ok(Next::Nothing)
    }

    /// Reads data from the host socket, up to the credit of the guest.
    fn read_data(
        &mut self,
        mut room: Buffers<'_>,
        list: &mut IoBuffers,
    ) -> Result<Next, QueueError> {
        let in_flight = self.sent.wrapping_sub(self.guest_credit.forwarded);
        let credit = self.guest_credit.allocated.saturating_sub(in_flight);
        if credit == 0 {
            // One request is sufficient, because the guest then announces new credit.
            let has_asked = std::mem::replace(&mut self.has_asked_for_credit, true);
            return Ok(if has_asked {
                Next::Nothing
            } else {
                Next::Packet(Operation::CreditRequest, 0, 0)
            });
        }
        self.has_asked_for_credit = false;
        let size = ByteSize::from_bytes(credit.into()).min(room.size());
        list.clear();
        for part in room.take(size)?.parts() {
            list.push(part.address, part.size)?;
        }
        let read = loop {
            match list.read_from(&self.stream, &mut []) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                read => break read,
            }
        };
        list.clear();
        Ok(match read {
            Ok(ByteSize::ZERO) => {
                self.host_shutdown = NO_MORE_SENT;
                Next::Nothing
            }
            Ok(size) => {
                // The conversion cannot fail, because the credit limits the size.
                let size = u32::try_from(size.as_u64()).unwrap_or(0);
                self.sent = self.sent.wrapping_add(size);
                Next::Packet(Operation::Data, 0, size)
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Next::Nothing,
            Err(_) => Next::Failed,
        })
    }
}

/// Performs a non-blocking transfer. Repeats it after an interruption, and returns a size of 0 if
/// it would block.
fn without_waiting(mut action: impl FnMut() -> io::Result<ByteSize>) -> io::Result<ByteSize> {
    loop {
        match action() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(ByteSize::ZERO),
            result => return result,
        }
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use std::os::fd::AsRawFd;

    use vmm_sys_util::epoll::{ControlOperation, Epoll, EpollEvent, EventSet};

    use super::*;

    #[test]
    fn a_forwarded_shutdown_does_not_cause_an_event_loop() {
        let (stream, _program) = UnixStream::pair().unwrap();
        let epoll = Epoll::new().unwrap();
        let events = EventSet::IN | EventSet::OUT | EventSet::EDGE_TRIGGERED;
        let event = EpollEvent::new(events, 0);
        epoll
            .ctl(ControlOperation::Add, stream.as_raw_fd(), event)
            .unwrap();
        let count = || epoll.wait(0, &mut [EpollEvent::default()]).unwrap();

        let ports = Ports { host: 1, guest: 2 };
        let mut connection = Connection::from_host(Arc::new(stream), ports);
        connection.guest = GuestEnd::Connected;
        connection.guest_shutdown = NO_MORE_SENT;
        assert_eq!(count(), 1);
        assert_eq!(connection.flush(), Verdict::Keep);
        // The shutdown itself causes one event.
        assert_eq!(count(), 1);
        assert_eq!(connection.flush(), Verdict::Keep);
        assert_eq!(count(), 0);
    }
}
