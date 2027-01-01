//! The connection of one client, and the connection to the VM that belongs to it.

use std::io::{self, ErrorKind, Read, Write};
use std::iter;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags};
use rustls::ServerConnection;

use crate::gateway::is_temporary;

/// The number of bytes that are moved at once, which is the maximum size of a TLS record.
const PIECE_SIZE: usize = 16 << 10;

/// The number of pieces that one client can move before the next client gets its turn.
const PIECES_PER_TURN: usize = 16;

/// The time that a client has to close the connection after the last data of the VM.
const DISCARD_TIMEOUT: Duration = Duration::from_secs(2);

/// A client and its connection to the VM. No operation blocks. Data is read from one side only
/// after the other side has accepted all previous data.
#[derive(Debug)]
pub(crate) struct Connection {
    /// The socket of the client.
    client: TcpStream,
    /// The address of the client.
    address: SocketAddr,
    /// The TLS state, with the encrypted data that the client has not accepted yet.
    tls: ServerConnection,
    /// The connection to the VM.
    vm: VmSide,
    /// Decrypted data from the client that the VM has not accepted yet.
    for_vm: Vec<u8>,
    /// Whether the client can send more data.
    input: Input,
    /// The time since which the client has accepted no data, if data is waiting for it.
    stalled_since: Option<Instant>,
    /// The time of the connection to the VM, if there is or was one.
    place_since: Option<Instant>,
    /// The time of the last transfer in either direction.
    last_transfer: Instant,
}

/// The state of the connection to the VM.
#[derive(Debug)]
enum VmSide {
    /// There is none, because the handshake is incomplete. This is its deadline.
    Closed(Instant),
    /// The certificate of the client was verified. The gateway has to connect it to the VM.
    Awaited,
    /// The connection is open.
    Open(UnixStream),
    /// The VM has closed the connection.
    Finished,
    /// The client has all data of the VM. Until this time, the gateway discards what the client
    /// still sends.
    Discarding(Instant),
}

/// The state of the data stream from a client.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Input {
    /// The client can send more data.
    Open,
    /// The client has closed the stream. The VM learns this after the remaining data.
    Ending,
    /// The stream to the VM is closed too.
    Ended,
}

/// Whether a connection is still needed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Liveness {
    /// The connection waits for one of its sides.
    Open,
    /// The connection has ended.
    Over,
}

/// Whether a step moved data, so that another step may be possible.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Progress {
    /// The step moved data.
    Made,
    /// The step has to wait for a socket.
    None,
}

impl Connection {
    /// Returns the connection of a client that must complete the handshake before `deadline`.
    pub(crate) fn new(
        client: TcpStream,
        address: SocketAddr,
        tls: ServerConnection,
        deadline: Instant,
    ) -> io::Result<Self> {
        client.set_nonblocking(true)?;
        Ok(Self {
            client,
            address,
            tls,
            vm: VmSide::Closed(deadline),
            for_vm: Vec::new(),
            input: Input::Open,
            stalled_since: None,
            place_since: None,
            last_transfer: Instant::now(),
        })
    }

    /// Returns the time at which the connection must be closed, if there is one.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        match self.vm {
            VmSide::Closed(deadline) | VmSide::Discarding(deadline) => Some(deadline),
            VmSide::Awaited | VmSide::Open(_) | VmSide::Finished => None,
        }
    }

    /// Returns the address of the client.
    pub(crate) fn address(&self) -> SocketAddr {
        self.address
    }

    /// Returns whether the handshake is incomplete.
    pub(crate) fn is_unverified(&self) -> bool {
        matches!(self.vm, VmSide::Closed(_))
    }

    /// Returns whether the certificate was verified, but the client is not connected to the VM yet.
    pub(crate) fn is_waiting(&self) -> bool {
        matches!(self.vm, VmSide::Awaited)
    }

    /// Returns whether the client is connected to the VM, or receives its last data.
    pub(crate) fn has_place(&self) -> bool {
        self.place_since.is_some()
    }

    /// Returns the time at which the client was connected to the VM.
    pub(crate) fn place_since(&self) -> Option<Instant> {
        self.place_since
    }

    /// Returns the time of the last transfer in either direction.
    pub(crate) fn last_transfer(&self) -> Instant {
        self.last_transfer
    }

    /// Returns the time since which the client has accepted no data, if data is waiting for it.
    pub(crate) fn stalled_since(&self) -> Option<Instant> {
        self.stalled_since
    }

    /// Returns the sockets to poll, and the events. The socket of the client is always included,
    /// because `poll` reports a reset even without any requested events. The socket of the VM is
    /// left out while none of its events can be handled, because `poll` would otherwise return
    /// immediately after the VM has closed it.
    pub(crate) fn files(&self) -> impl Iterator<Item = PollFd<'_>> {
        let mut client = PollFlags::empty();
        client.set(PollFlags::IN, self.can_receive_from_client());
        client.set(PollFlags::OUT, self.tls.wants_write());
        let client = PollFd::new(&self.client, client);

        let mut awaited = PollFlags::empty();
        awaited.set(PollFlags::IN, !self.tls.wants_write());
        let has_news = !self.for_vm.is_empty() || self.input == Input::Ending;
        awaited.set(PollFlags::OUT, has_news);
        let vm = match &self.vm {
            VmSide::Open(vm) if !awaited.is_empty() => Some(PollFd::new(vm, awaited)),
            _ => None,
        };
        iter::once(client).chain(vm)
    }

    /// Connects the client to the VM. `vm` is a new and non-blocking connection.
    pub(crate) fn let_in(&mut self, vm: UnixStream) {
        log::info!("the client at {} is connected", self.address);
        self.vm = VmSide::Open(vm);
        let now = Instant::now();
        self.place_since = Some(now);
        self.last_transfer = now;
    }

    /// Moves all data that can be moved without blocking. Fails if one side has disconnected.
    pub(crate) fn advance(&mut self) -> io::Result<Liveness> {
        for _ in 0..PIECES_PER_TURN {
            if matches!(self.vm, VmSide::Discarding(_)) {
                match self.discard()? {
                    Progress::Made => continue,
                    Progress::None => break,
                }
            }
            let steps = [
                self.receive_from_client()?,
                self.end_handshake(),
                self.send_to_vm()?,
                self.receive_from_vm()?,
                self.send_to_client()?,
            ];
            if matches!(self.vm, VmSide::Finished) && !self.tls.wants_write() {
                if self.input != Input::Open {
                    return Ok(Liveness::Over);
                }
                self.stop_sending()?;
            }
            if !steps.contains(&Progress::Made) {
                break;
            }
            self.last_transfer = Instant::now();
        }
        let is_client_in_use = self.can_receive_from_client() || self.tls.wants_write();
        // Without a transfer, only this shows that the client has reset the connection.
        if !is_client_in_use && let Some(error) = self.client.take_error()? {
            return Err(error);
        }
        Ok(Liveness::Open)
    }

    /// Returns whether the gateway can process data from the client.
    fn can_receive_from_client(&self) -> bool {
        match self.vm {
            VmSide::Discarding(_) => true,
            _ => self.for_vm.is_empty() && self.tls.wants_read(),
        }
    }

    /// Closes the stream to the client, but not the stream from the client. If data arrived after a
    /// complete close, the kernel would reset the connection, and the client could lose the last
    /// response.
    fn stop_sending(&mut self) -> io::Result<()> {
        self.client.shutdown(Shutdown::Write)?;
        let now = Instant::now();
        self.vm = VmSide::Discarding(now.checked_add(DISCARD_TIMEOUT).unwrap_or(now));
        Ok(())
    }

    /// Discards data from the client. Fails at the end of the stream.
    fn discard(&mut self) -> io::Result<Progress> {
        match self.client.read(&mut [0; PIECE_SIZE]) {
            Ok(0) => Err(ErrorKind::UnexpectedEof.into()),
            Ok(_) => Ok(Progress::Made),
            Err(error) if is_temporary(&error) => Ok(Progress::None),
            Err(error) => Err(error),
        }
    }

    /// Receives and decrypts data from the client.
    fn receive_from_client(&mut self) -> io::Result<Progress> {
        if !self.can_receive_from_client() {
            return Ok(Progress::None);
        }
        match self.tls.read_tls(&mut self.client) {
            // An orderly end is announced with a `close_notify` alert.
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(_) => {}
            Err(error) if is_temporary(&error) => return Ok(Progress::None),
            Err(error) => return Err(error),
        }
        if let Err(error) = self.tls.process_new_packets() {
            // The alert tells the client the reason.
            let _ = self.tls.write_tls(&mut self.client);
            return Err(io::Error::new(ErrorKind::InvalidData, error));
        }
        // The buffer is emptied, because `poll` does not report data that is already decrypted.
        let mut piece = [0; PIECE_SIZE];
        loop {
            match self.tls.reader().read(&mut piece) {
                Ok(0) => {
                    self.input = Input::Ending;
                    return Ok(Progress::Made);
                }
                Ok(count) => self.for_vm.extend(piece.iter().take(count)),
                Err(error) if is_temporary(&error) => return Ok(Progress::Made),
                Err(error) => return Err(error),
            }
        }
    }

    /// Takes note of the verified certificate once the handshake is complete.
    fn end_handshake(&mut self) -> Progress {
        if !self.is_unverified() || self.tls.is_handshaking() {
            return Progress::None;
        }
        self.vm = VmSide::Awaited;
        Progress::Made
    }

    /// Sends decrypted data to the VM.
    fn send_to_vm(&mut self) -> io::Result<Progress> {
        let VmSide::Open(vm) = &mut self.vm else {
            return Ok(Progress::None);
        };
        if self.for_vm.is_empty() {
            if self.input != Input::Ending {
                return Ok(Progress::None);
            }
            self.input = Input::Ended;
            return match vm.shutdown(Shutdown::Write) {
                // macOS reports this if the VM has closed the connection. Its last data can still
                // be on the way to the client.
                Err(error) if error.kind() != ErrorKind::NotConnected => Err(error),
                _ => Ok(Progress::Made),
            };
        }
        match vm.write(&self.for_vm) {
            Ok(count) => {
                self.for_vm.drain(..count);
                Ok(Progress::Made)
            }
            Err(error) if is_temporary(&error) => Ok(Progress::None),
            // The VM reads no more, for example because it has refused a request before its end.
            // The client still needs the last response.
            Err(error) if is_closed(&error) => {
                self.for_vm.clear();
                Ok(Progress::Made)
            }
            Err(error) => Err(error),
        }
    }

    /// Receives and encrypts data from the VM, if the client has accepted all previous data.
    fn receive_from_vm(&mut self) -> io::Result<Progress> {
        let VmSide::Open(vm) = &mut self.vm else {
            return Ok(Progress::None);
        };
        if self.tls.wants_write() {
            return Ok(Progress::None);
        }
        let mut piece = [0; PIECE_SIZE];
        let count = match vm.read(&mut piece) {
            Ok(count) => count,
            Err(error) if is_temporary(&error) => return Ok(Progress::None),
            // Linux reports this after the last data if the VM has not read everything.
            Err(error) if is_closed(&error) => 0,
            Err(error) => return Err(error),
        };
        if count == 0 {
            self.tls.send_close_notify();
            self.vm = VmSide::Finished;
        } else {
            let received = piece.get(..count).unwrap_or_default();
            self.tls.writer().write_all(received)?;
        }
        Ok(Progress::Made)
    }

    /// Sends encrypted data to the client.
    fn send_to_client(&mut self) -> io::Result<Progress> {
        if !self.tls.wants_write() {
            return Ok(Progress::None);
        }
        match self.tls.write_tls(&mut self.client) {
            Ok(_) => {
                self.stalled_since = None;
                Ok(Progress::Made)
            }
            Err(error) if is_temporary(&error) => {
                self.stalled_since.get_or_insert_with(Instant::now);
                Ok(Progress::None)
            }
            Err(error) => Err(error),
        }
    }
}

/// Returns whether an error of a socket means that the other side has closed it.
fn is_closed(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
    )
}
