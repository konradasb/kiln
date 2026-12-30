//! The process that creates the `io_uring` instances of a confined VM, and connects to its disk
//! servers and to the back ends of its vhost-user devices.
//!
//! ```text
//!   control thread                              ring server
//!   1. the files of a disk ───── socket ──────▶ keeps the request
//!   2. io_uring_setup ─────── seccomp trap ───▶ creates and restricts the ring
//!   3. returns with the ring ◀── new file ───── sends the description, answers the call
//! ```
//!
//! Linux does not allow a ring to be sent over a socket. The seccomp filter of the control thread
//! therefore passes `io_uring_setup` to this process, which can answer the call with a file.
//!
//! The server also serves all forks of the VM, which inherit the filter. Each VM has a connection
//! of its own, and the server ends when all of them are closed.
//!
//! A confined VM may not connect to sockets either. The server therefore also establishes the
//! [connections to disk servers and back ends](socket_connection).
//!
//! The guest of a VM may have taken over its process, and must not affect the other VMs:
//!
//! - The only effect of a request is a ring that can access the files in the request, or a
//!   connection to a socket in the directory in the request.
//! - A system call belongs to the request with the same random token. No VM can therefore answer
//!   the call of another one.
//! - Each connection has at most one pending request, and an invalid message ends only its own
//!   connection.
//! - A VM and its descendants cannot [use up the open files](SharedOpenFiles) of the server.

pub(crate) mod socket_connection;

use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;

use kiln_confinement::{Confinement, ThreadKind, TrapListener, TrappedCall};
use kiln_fork::{Branch, Purpose, SharedOpenFiles, Usage};
use kiln_unix_socket::receive_with_files_now;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{Mode, OFlags, open};
use rustix::io::{Errno, retry_on_intr};
use rustix::net::{SendFlags, send};
use rustix::process::{fchdir, setsid};
use rustix::stdio::{dup2_stdin, dup2_stdout};
use rustix::thread::set_name;
use zerocopy::IntoBytes;

use crate::disk_ring;
use crate::system_calls::is_temporary;
use socket_connection::{SocketName, SocketTypes};

/// The maximum number of messages that the server receives from each VM before it answers a system
/// call. The request is much closer to the start of the queue, unless a VM sends messages without
/// end.
const MAX_ROUNDS: usize = 1024;

/// The size of a message, which consists of its type and the fields of this type. Unused bytes are
/// zero.
const MESSAGE_SIZE: usize = 1 + SocketName::SIZE;

/// A message to the server.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Message {
    /// Passes the listener for the system calls. It is the only file.
    Listener,
    /// Passes the connection of a new VM. It is the only file.
    Connection,
    /// Announces a call of `io_uring_setup`. The first file is a socket for the description of the
    /// ring, and the others are the files of the disk.
    Ring {
        /// A random number, which is also the first argument of the call.
        token: u64,
        /// The minimum number of entries.
        size: u16,
    },
    /// Requests a connection to the socket with this name, whose type is `SOCK_SEQPACKET`. The
    /// first file is a socket for the result, and the second one is the directory.
    Socket(SocketName),
    /// The same for a socket whose type is `SOCK_STREAM`.
    StreamSocket(SocketName),
}

impl Message {
    /// Returns the message as bytes.
    pub(crate) fn to_bytes(self) -> [u8; MESSAGE_SIZE] {
        let mut bytes = [0; MESSAGE_SIZE];
        let [kind, fields @ ..] = &mut bytes;
        *kind = match self {
            Self::Listener => 0,
            Self::Ring { token, size } => {
                let (first, others) = fields.split_at_mut(size_of::<u64>());
                let (second, _) = others.split_at_mut(size_of::<u16>());
                first.copy_from_slice(&token.to_le_bytes());
                second.copy_from_slice(&size.to_le_bytes());
                1
            }
            Self::Connection => 2,
            Self::Socket(name) => {
                *fields = *name.as_bytes();
                3
            }
            Self::StreamSocket(name) => {
                *fields = *name.as_bytes();
                4
            }
        };
        bytes
    }

    /// Returns the message in `bytes`, if it is valid.
    fn from_bytes(bytes: &[u8; MESSAGE_SIZE]) -> Option<Self> {
        let [kind, fields @ ..] = bytes;
        match kind {
            0 => Some(Self::Listener),
            1 => {
                let (token, others) = fields.split_first_chunk()?;
                let (size, _) = others.split_first_chunk()?;
                Some(Self::Ring {
                    token: u64::from_le_bytes(*token),
                    size: u16::from_le_bytes(*size),
                })
            }
            2 => Some(Self::Connection),
            3 => Some(Self::Socket(SocketName::from_bytes(*fields))),
            4 => Some(Self::StreamSocket(SocketName::from_bytes(*fields))),
            _ => None,
        }
    }
}

/// A request for a ring.
struct Request {
    /// The first argument of the system call.
    token: u64,
    /// The minimum number of entries.
    size: u16,
    /// The socket for the description of the ring.
    answer: OwnedFd,
    /// The files of the disk.
    files: Vec<OwnedFd>,
}

/// The connection to a VM.
struct Client {
    /// The socket for messages.
    socket: OwnedFd,
    /// The branch of the VM, or `None` for the first VM.
    branch: Option<Branch>,
    /// The request whose system call has not arrived yet. A VM creates one ring at a time.
    request: Option<Request>,
}

/// The result of an attempt to receive a message.
enum Received {
    /// A message with its files.
    Message(Message, Vec<OwnedFd>),
    /// A message whose files the server could not open. The VM notices that the server has closed
    /// them, or repeats its request.
    WithoutFiles,
    /// No message. A VM can keep a copy of the server's socket, and thus receive a message itself
    /// after the server has noticed it.
    Nothing,
    /// The connection must end.
    End,
}

impl Client {
    /// Creates a client without a request.
    fn new(socket: OwnedFd, branch: Option<Branch>) -> Self {
        Self {
            socket,
            branch,
            request: None,
        }
    }

    /// Returns the files that the server has open for this client.
    fn usage(&self) -> Usage {
        let request = self.request.as_ref();
        Usage {
            branch: self.branch,
            // The socket for messages, and the one for the answer.
            files: request.map_or(1, |request| request.files.len().saturating_add(2)),
        }
    }

    /// Receives a message with its files, without waiting: the other VMs need the server too.
    fn receive(&self) -> Received {
        let mut bytes = [0; MESSAGE_SIZE];
        let mut files = Vec::new();
        // The sender writes each message at once, so a partial message is invalid.
        match receive_with_files_now(&self.socket, &mut bytes, &mut files) {
            Ok(MESSAGE_SIZE) => Message::from_bytes(&bytes)
                .map_or(Received::End, |message| Received::Message(message, files)),
            Ok(0) => Received::End,
            Ok(_) => {
                log::debug!("the ring server has received an incomplete message");
                Received::End
            }
            Err(error) if error.kind() == ErrorKind::InvalidData => {
                log::debug!("the ring server ignores a message: {error}");
                Received::WithoutFiles
            }
            Err(error) if is_temporary(&error) => Received::Nothing,
            Err(error) => {
                log::debug!("the ring server cannot receive a message: {error}");
                Received::End
            }
        }
    }
}

/// The state of the server.
struct Server {
    /// The connections to the VMs.
    clients: Vec<Client>,
    /// The open files that the VMs share.
    open_files: SharedOpenFiles,
    /// The listener for the system calls, once it has been received.
    listener: Option<TrapListener>,
    /// The working directory of this process.
    root: OwnedFd,
    /// The sockets to which the VMs can request connections.
    types: SocketTypes,
}

/// Starts the server in a new process. Returns the socket for messages.
///
/// # Errors
///
/// Fails if the host cannot create a process, or if the program has not [allowed
/// forks](kiln_fork::allow_forks_with_threads) and has several threads.
pub(crate) fn start(types: SocketTypes) -> io::Result<OwnedFd> {
    kiln_fork::check_threads()?;
    let (client, socket) = UnixStream::pair()?;
    let socket = OwnedFd::from(socket);
    let kept = [socket.as_raw_fd()];
    let main = || match socket.try_clone().and_then(|socket| run(socket, types)) {
        Ok(()) => 0,
        Err(error) => {
            log::error!("the ring server has failed: {error}");
            1
        }
    };
    // SAFETY: the child uses only the descriptor in `kept`, and no value of another thread. It also
    // allocates memory and writes to the log, which is possible after the check above.
    unsafe { kiln_fork::fork(&kept, main) }?;
    Ok(client.into())
}

/// Confines this process, and answers requests until all VMs have closed their connections.
fn run(socket: OwnedFd, types: SocketTypes) -> io::Result<()> {
    set_name(c"kiln-rings")?;
    // Signals from the terminal are for the VM.
    setsid()?;
    // Other programs may wait until all copies of the VM's input and output are closed.
    dup2_stdin(&socket)?;
    dup2_stdout(&socket)?;
    let open_files = SharedOpenFiles::raise_limit()?;
    let root = root_directory()?;
    fchdir(&root)?;
    Confinement::new(ThreadKind::RingServer)?.apply()?;
    let mut server = Server::new(socket, open_files, root, types);
    while !server.clients.is_empty() {
        server.serve_once()?;
    }
    Ok(())
}

/// Opens the root directory, only for changes of the working directory.
fn root_directory() -> io::Result<OwnedFd> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(open("/", flags, Mode::empty())?)
}

impl Server {
    /// Creates a server for the first VM with the connection `socket`.
    fn new(
        socket: OwnedFd,
        open_files: SharedOpenFiles,
        root: OwnedFd,
        types: SocketTypes,
    ) -> Self {
        Self {
            clients: vec![Client::new(socket, None)],
            open_files,
            listener: None,
            root,
            types,
        }
    }

    /// Waits for messages or a system call, and handles them.
    fn serve_once(&mut self) -> io::Result<()> {
        let calls = self.receive_messages(None)?;
        // No thread has the filter any more, which the kernel would report without end. In
        // contrast, `ERR` only means that the kernel has interrupted its own wait for the lock of
        // the filter.
        if calls.contains(PollFlags::HUP) {
            self.listener = None;
        }
        if calls.contains(PollFlags::IN)
            && let Some(call) = self.receive_call()
        {
            let request = self.request_of(call.first_argument())?;
            // A message does not replace the listener.
            let Some(listener) = &self.listener else {
                return Ok(());
            };
            let result = answer(listener, &call, request);
            // The thread may have ended in the meantime.
            if let Err(error) = result {
                log::debug!("cannot answer a request for a ring: {error}");
                let _ = listener.refuse(&call, &error);
            }
        }
        Ok(())
    }

    /// Receives a system call, and closes a listener that fails. The other VMs still need the
    /// server for connections.
    fn receive_call(&mut self) -> Option<TrappedCall> {
        let received = self.listener.as_ref()?.receive();
        received.unwrap_or_else(|error| {
            log::warn!("the ring server cannot receive system calls: {error}");
            self.listener = None;
            None
        })
    }

    /// Returns the request with this token.
    ///
    /// The request precedes the call, but the server can notice the call first: `poll` checks the
    /// sockets before the listener, and both can arrive in between. All pending messages are
    /// therefore received here.
    fn request_of(&mut self, token: u64) -> io::Result<Option<Request>> {
        for _ in 0..MAX_ROUNDS {
            for client in &mut self.clients {
                let request = client.request.take_if(|request| request.token == token);
                if request.is_some() {
                    return Ok(request);
                }
            }
            if !self.has_message()? {
                break;
            }
            self.receive_messages(Some(&Timespec::default()))?;
        }
        Ok(None)
    }

    /// Returns whether any VM has sent a message or closed its connection.
    fn has_message(&self) -> io::Result<bool> {
        let mut files: Vec<_> = self.clients.iter().map(readable).collect();
        let count = retry_on_intr(|| poll(&mut files, Some(&Timespec::default())))?;
        Ok(count > 0)
    }

    /// Waits for messages and system calls. Receives one message of each VM that has sent any, and
    /// returns the events of the listener.
    fn receive_messages(&mut self, timeout: Option<&Timespec>) -> io::Result<PollFlags> {
        let listener = self.listener.as_ref();
        let listener = listener.map(|listener| PollFd::new(listener, PollFlags::IN));
        let mut files: Vec<_> = self.clients.iter().map(readable).chain(listener).collect();
        match poll(&mut files, timeout) {
            Ok(_) => {}
            Err(Errno::INTR) => return Ok(PollFlags::empty()),
            Err(error) => return Err(error.into()),
        }
        let events: Vec<_> = files.iter().map(PollFd::revents).collect();
        let (of_clients, of_listener) = events.split_at(self.clients.len());
        // In descending order, neither a new connection nor the removal of an ended one changes the
        // index of a client that follows in this loop.
        for (index, events) in of_clients.iter().enumerate().rev() {
            if !events.is_empty() {
                self.receive_from(index);
            }
        }
        Ok(of_listener.first().copied().unwrap_or(PollFlags::empty()))
    }

    /// Receives and handles one message of the client with this index. Removes the client if its
    /// connection must end, and moves the last client to its index.
    fn receive_from(&mut self, index: usize) {
        match self.clients.get(index).map(Client::receive) {
            Some(Received::Message(message, files)) => self.handle(message, files, index),
            Some(Received::End) => drop(self.clients.swap_remove(index)),
            Some(Received::WithoutFiles | Received::Nothing) | None => {}
        }
    }

    /// Handles a message of the client with this index.
    fn handle(&mut self, message: Message, files: Vec<OwnedFd>, index: usize) {
        let mut files = files.into_iter();
        match (message, files.next()) {
            // A second listener would come from a thread that the guest has taken over.
            (Message::Listener, Some(file)) if self.listener.is_none() => {
                self.listener = Some(TrapListener::from(file)).filter(TrapListener::is_genuine);
            }
            (Message::Connection, Some(socket)) => self.connect(socket, index),
            (Message::Ring { token, size }, Some(answer)) => {
                let request = Request {
                    token,
                    size,
                    answer,
                    files: files.collect(),
                };
                self.keep(request, index);
            }
            (Message::Socket(name), Some(answer)) => {
                if let Some(directory) = files.next() {
                    let connect = kiln_message_socket::connect_now;
                    socket_connection::answer(&answer, &directory, &name, &self.root, connect);
                }
            }
            (Message::StreamSocket(name), Some(answer))
                if self.types == SocketTypes::MessagesAndStreams =>
            {
                if let Some(directory) = files.next() {
                    let connect = kiln_unix_socket::connect_now;
                    socket_connection::answer(&answer, &directory, &name, &self.root, connect);
                }
            }
            _ => log::debug!("the ring server ignores an invalid message"),
        }
    }

    /// Adds the connection of a new VM, which the client with this index has introduced. A refused
    /// connection is closed.
    fn connect(&mut self, socket: OwnedFd, index: usize) {
        let Some(parent) = self.clients.get(index).map(|client| client.branch) else {
            return;
        };
        if !self.allows(parent, 1, Purpose::Connection) {
            log::debug!("the ring server refuses a connection, because too many files are open");
            return;
        }
        let branch = self.open_files.branch_of_child(parent);
        self.clients.push(Client::new(socket, Some(branch)));
    }

    /// Keeps a request of the client with this index until its system call arrives. The call of a
    /// refused request fails.
    fn keep(&mut self, request: Request, index: usize) {
        let Some(client) = self.clients.get_mut(index) else {
            return;
        };
        // An earlier request has failed before its system call.
        client.request = None;
        let branch = client.branch;
        // The socket for the answer is a file too.
        let count = request.files.len().saturating_add(1);
        if !self.allows(branch, count, Purpose::Request) {
            log::debug!("the ring server refuses a request, because too many files are open");
            return;
        }
        if let Some(client) = self.clients.get_mut(index) {
            client.request = Some(request);
        }
    }

    /// Returns whether a VM of this branch can have `additional` files.
    fn allows(&self, branch: Option<Branch>, additional: usize, purpose: Purpose) -> bool {
        let usages = self.clients.iter().map(Client::usage);
        self.open_files.allow(usages, branch, additional, purpose)
    }
}

/// Returns the entry of a client for `poll`.
fn readable(client: &Client) -> PollFd<'_> {
    PollFd::new(&client.socket, PollFlags::IN)
}

/// Answers a system call with the ring that its thread has requested.
fn answer(listener: &TrapListener, call: &TrappedCall, request: Option<Request>) -> io::Result<()> {
    let request = request.ok_or(ErrorKind::InvalidInput)?;
    let files: Vec<_> = request.files.iter().map(AsFd::as_fd).collect();
    let (ring, description) = disk_ring::create(&files, request.size)?;
    // The socket belongs to the VM, so the server does not wait for space in it.
    let flags = SendFlags::DONTWAIT | SendFlags::NOSIGNAL;
    send(&request.answer, description.as_bytes(), flags)?;
    listener.answer_with_file(call, ring.as_fd())
}

#[cfg(test)]
mod tests;
