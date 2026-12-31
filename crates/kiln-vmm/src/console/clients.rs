//! The clients of a console, which attach and detach while the guest runs.
//!
//! Every client receives the guest's output from the time of its attachment, and the input of all
//! clients goes to the guest. A client that does not read loses the oldest output, and does not
//! block others.

use std::io::{self, ErrorKind, Read};
use std::mem;
use std::os::unix::net::UnixStream;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use kiln_error_codes::ErrorCode;
use kiln_event_loop::{Source, Sources, Token};
use kiln_unix_socket::has_hung_up;
use thiserror::Error;

use super::READ_SIZE;
use super::pending_output::PendingOutput;
use crate::VmState;

/// The maximum number of clients of a console.
const MAX_CLIENTS: usize = 16;

/// A client of a console, with its connection.
#[derive(Debug)]
pub struct ConsoleClient {
    /// The connection, which must be non-blocking.
    pub stream: UnixStream,
    /// The bytes to send before any output of the guest.
    pub greeting: Vec<u8>,
    /// Input that the client has already sent.
    pub input: Vec<u8>,
}

/// The reason why a client cannot attach to a console.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum AttachError {
    /// The machine no longer exists, and neither does its console.
    #[error("the VM is {0} and no longer has a console")]
    Ended(VmState),
    /// The spec disables the console output.
    #[error("the spec of the VM disables the console: `serial.output` is `none`")]
    NoConsole,
    /// The console has the maximum number of clients.
    #[error("the console already has the maximum of {MAX_CLIENTS} clients")]
    TooManyClients,
}

impl AttachError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Ended(_) => ErrorCode::StateNotAllowed,
            Self::NoConsole => ErrorCode::NoConsole,
            Self::TooManyClients => ErrorCode::ConsoleFull,
        }
    }
}

/// The queue of clients that wait for admission by the console thread.
#[derive(Debug, Default)]
pub(super) struct Entrance(Mutex<Visitors>);

/// The contents of the queue.
#[derive(Debug, Default)]
struct Visitors {
    /// The waiting clients.
    arrived: Vec<ConsoleClient>,
    /// The number of clients, including the attached ones.
    count: usize,
}

impl Entrance {
    /// Adds a client to the queue, unless the console has the maximum number of clients.
    pub(super) fn arrive(&self, client: ConsoleClient) -> Result<(), AttachError> {
        let mut visitors = self.visitors();
        if visitors.count >= MAX_CLIENTS {
            return Err(AttachError::TooManyClients);
        }
        visitors.count = visitors.count.saturating_add(1);
        visitors.arrived.push(client);
        Ok(())
    }

    /// Removes and returns the waiting clients.
    fn take(&self) -> Vec<ConsoleClient> {
        mem::take(&mut self.visitors().arrived)
    }

    /// Reduces the number of clients after some have detached.
    fn leave(&self, count: usize) {
        let mut visitors = self.visitors();
        visitors.count = visitors.count.saturating_sub(count);
    }

    /// Returns the queue. No thread can panic while it changes the queue, so a poisoned lock is
    /// valid.
    fn visitors(&self) -> MutexGuard<'_, Visitors> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The attached clients.
pub(super) struct Clients {
    /// The event sources of the console task.
    sources: Sources,
    /// The token for events of clients.
    token: Token,
    /// The clients.
    present: Vec<Client>,
}

impl Clients {
    /// Returns an empty set. `token` identifies events of clients.
    pub(super) fn new(sources: Sources, token: Token) -> Self {
        Self {
            sources,
            token,
            present: Vec::new(),
        }
    }

    /// Attaches all waiting clients.
    pub(super) fn admit(&mut self, entrance: &Entrance) {
        for client in entrance.take() {
            match Client::new(client, &self.sources, self.token) {
                Ok(client) => self.present.push(client),
                Err(error) => {
                    log::warn!("cannot attach a client to the console: {error}");
                    entrance.leave(1);
                }
            }
        }
    }

    /// Adds output for all clients, and sends as much as possible without blocking.
    pub(super) fn print(&mut self, lost: u64, bytes: &[u8], entrance: &Entrance) {
        self.keep(entrance, |client| client.print(lost, bytes).is_ok());
    }

    /// Sends output that did not fit into the connections before, without blocking.
    pub(super) fn send_pending(&mut self, entrance: &Entrance) {
        self.print(0, &[], entrance);
    }

    /// Appends input of the clients to `input`, up to `capacity`. Returns whether there may be
    /// more.
    ///
    /// If the space is not enough for all clients, the next call starts with the first client that
    /// had none. A client that always has input therefore does not block others.
    pub(super) fn read(
        &mut self,
        input: &mut Vec<u8>,
        capacity: usize,
        entrance: &Entrance,
    ) -> bool {
        let mut has_more = false;
        let mut served = 0_usize;
        let mut is_full = false;
        self.keep(entrance, |client| {
            is_full |= capacity.saturating_sub(input.len()) < READ_SIZE;
            if is_full {
                return !client.has_hung_up();
            }
            match client.read() {
                Ok(bytes) => {
                    if let Some(bytes) = bytes {
                        input.extend(bytes);
                        has_more = true;
                    }
                    served = served.saturating_add(1);
                    true
                }
                Err(_) => false,
            }
        });
        // The served clients are still present, so their number is at most the length.
        self.present.rotate_left(served);
        has_more
    }

    /// Sends the remaining output until the deadline, and then detaches all clients.
    pub(super) fn finish(&mut self, deadline: Instant, entrance: &Entrance) {
        let mut clients = mem::take(&mut self.present);
        for client in &mut clients {
            client.output.finish(&*client.stream, deadline);
        }
        entrance.leave(clients.len());
    }

    /// Calls a function for each client, and detaches the clients for which it returns false.
    fn keep(&mut self, entrance: &Entrance, stays: impl FnMut(&mut Client) -> bool) {
        let before = self.present.len();
        self.present.retain_mut(stays);
        entrance.leave(before.saturating_sub(self.present.len()));
    }
}

/// An attached client.
struct Client {
    /// The connection.
    stream: Source<UnixStream>,
    /// Output that has not been sent yet.
    output: PendingOutput,
    /// Input that arrived before the attachment.
    early_input: Vec<u8>,
}

impl Client {
    /// Attaches a client.
    fn new(client: ConsoleClient, sources: &Sources, token: Token) -> io::Result<Self> {
        Ok(Self {
            stream: sources.add_duplex(client.stream, token)?,
            output: PendingOutput::after(client.greeting),
            early_input: client.input,
        })
    }

    /// Adds output, and sends as much as possible without blocking.
    fn print(&mut self, lost: u64, bytes: &[u8]) -> io::Result<()> {
        self.output.add(lost, bytes);
        self.output.send(&*self.stream)
    }

    /// Returns input of the client, or `None` if there is none yet. Fails if the client has closed
    /// the connection.
    fn read(&mut self) -> io::Result<Option<Vec<u8>>> {
        if !self.early_input.is_empty() {
            let count = self.early_input.len().min(READ_SIZE);
            return Ok(Some(self.early_input.drain(..count).collect()));
        }
        let mut bytes = vec![0; READ_SIZE];
        loop {
            match (&*self.stream).read(&mut bytes) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(count) => {
                    bytes.truncate(count);
                    return Ok(Some(bytes));
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(None),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Returns whether the client has closed the connection, without reading its input.
    fn has_hung_up(&self) -> bool {
        has_hung_up(&self.stream)
    }
}
