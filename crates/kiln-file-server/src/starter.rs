//! The process that starts the file servers of directories that are added to a running VM.
//!
//! A confined VM process can neither fork a server nor open a directory. The starter is forked
//! from it before the confinement, and waits. A client then passes an open directory to the VM
//! process, which forwards the directory:
//!
//! ```text
//!   client ── open directory ──▶ VM process ── directory, socket ──▶ starter
//!                                     ▲                                 │ fork
//!                                     └────────── socket ──────── file server
//! ```
//!
//! A guest may have taken over the VM process. The starter therefore decides from the directory
//! itself what the guest may do. The flags of an open file show how the client has opened it, and
//! no filter of a VM process allows a change of the flag `O_APPEND`:
//!
//! - A directory that is open with `O_PATH` is refused. The VM process also has such directories
//!   for other purposes.
//! - The guest can write only to a directory that is open with `O_APPEND`. This flag has no other
//!   effect on a directory.
//!
//! The starter also serves all forks of the VM. Each VM has a connection of its own, and the
//! starter exits when all of them are closed. An invalid message ends only its own connection.
//!
//! The end of the connections alone is not a reliable sign for the end of the VMs: the far end of
//! a connection can itself be in a message to the starter. The starter therefore also exits when
//! [another file](ServerStarter::start) reports the end of the VMs. Its file servers do the same.
//!
//! A forked VM cannot use up the resources of the starter. Each connection is an open file, and so
//! is the descriptor that reports the end of each file server that the starter has forked. The VM
//! and its own descendants can have only [a share of these files](SharedOpenFiles), and therefore
//! also of the processes.

use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::Duration;

use kiln_fork::{Branch, Purpose, SharedOpenFiles, Usage, end_of};
use kiln_unix_socket::{ReceivedMessage, receive_message, send_with_files};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{FileType, OFlags, fcntl_getfl, fstat};
use rustix::io::retry_on_intr;
use rustix::net::{RecvFlags, SendFlags, recv, send};

use crate::process::Origin;
use crate::server::Privileges;
use crate::system::{self, Barrier};
use crate::{Access, Connection, ExtendedAttributes, ServerForks, process};

#[cfg(any(test, feature = "simulation"))]
pub(crate) mod simulation;

/// The timeout for the confirmation of a message.
const TIMEOUT: Duration = Duration::from_secs(5);

/// The size of a message in bytes.
const MESSAGE_SIZE: usize = 3;

/// A message to the starter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Message {
    /// Passes the connection of a new VM. It is the only file.
    Connection,
    /// Requests a file server. The first file is the directory, and the second one is the socket
    /// of the server.
    Server(Access, ExtendedAttributes),
}

impl Message {
    /// Returns the message as bytes.
    fn to_bytes(self) -> [u8; MESSAGE_SIZE] {
        match self {
            Self::Connection => [0; MESSAGE_SIZE],
            Self::Server(access, extended_attributes) => [
                1,
                match access {
                    Access::ReadOnly => 0,
                    Access::ReadWrite => 1,
                },
                match extended_attributes {
                    ExtendedAttributes::Unsupported => 0,
                    ExtendedAttributes::Supported => 1,
                },
            ],
        }
    }

    /// Returns the message in `bytes`, if it is valid.
    fn from_bytes(bytes: [u8; MESSAGE_SIZE]) -> Option<Self> {
        let messages = [
            Self::Connection,
            Self::Server(Access::ReadOnly, ExtendedAttributes::Unsupported),
            Self::Server(Access::ReadOnly, ExtendedAttributes::Supported),
            Self::Server(Access::ReadWrite, ExtendedAttributes::Unsupported),
            Self::Server(Access::ReadWrite, ExtendedAttributes::Supported),
        ];
        let mut messages = messages.into_iter();
        messages.find(|message| message.to_bytes() == bytes)
    }
}

/// The connection of a VM to the process that starts its file servers. The process exits when all
/// VMs that use it have closed their connections or ended.
#[derive(Debug)]
pub struct ServerStarter {
    /// The socket for messages.
    socket: UnixStream,
    /// The means to confine a server.
    barrier: Barrier,
}

impl ServerStarter {
    /// Starts the process. It is a fork of the current one, so this function must be called before
    /// the allocation of the guest memory, or while the memory is excluded from forks. `forks`
    /// applies to all servers that it starts.
    ///
    /// `end_of_vms` becomes readable when the processes of this VM and of all its forks have ended.
    /// The VMs must not be able to influence this file. Without it, the process relies on the
    /// connections.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a process, or if the program has not [allowed
    /// forks](kiln_fork::allow_forks_with_threads) and has several threads.
    pub fn start(forks: ServerForks, end_of_vms: Option<OwnedFd>) -> io::Result<Self> {
        let barrier = Barrier::of_this_process()?;
        let (near, far) = UnixStream::pair()?;
        process::start_starter(far, end_of_vms, barrier, forks)?;
        Ok(Self {
            socket: near,
            barrier,
        })
    }

    /// Returns the connection with this socket, which comes from the
    /// [descriptor](Self::as_fd) of another connection.
    ///
    /// # Errors
    ///
    /// Fails if the system does not report how it can confine a server.
    pub fn from_socket(socket: UnixStream) -> io::Result<Self> {
        let barrier = Barrier::of_this_process()?;
        Ok(Self { socket, barrier })
    }

    /// Starts a file server for an open directory. The caller must then call
    /// [`Connection::restore`]. The caller can be confined.
    ///
    /// The directory must be open for reading. If the guest may write to it, the directory must
    /// also be open with `O_APPEND`, and otherwise without.
    ///
    /// # Errors
    ///
    /// Fails if the directory is open with other flags, if the host cannot confine a server to it,
    /// or if the starter has exited.
    pub fn start_server(
        &self,
        directory: &OwnedFd,
        access: Access,
        extended_attributes: ExtendedAttributes,
    ) -> io::Result<Connection> {
        self.barrier.require()?;
        check_directory(directory, access)?;
        let (near, far) = system::connection()?;
        let message = Message::Server(access, extended_attributes);
        self.send(message, &[directory.as_fd(), far.as_fd()])?;
        Connection::new(near)
    }

    /// Returns the connection for a child, which must be forked afterwards and inherit its
    /// [socket](Self::as_fd). The child uses the same process.
    ///
    /// # Errors
    ///
    /// Fails if the starter has exited, or if this process has reached its limit of open files.
    pub fn for_child(&self) -> io::Result<Self> {
        let (near, far) = UnixStream::pair()?;
        self.send(Message::Connection, &[far.as_fd()])?;
        Ok(Self {
            socket: near,
            barrier: self.barrier,
        })
    }

    /// Sends a message with files. Afterwards, the caller can close them.
    fn send(&self, message: Message, files: &[BorrowedFd<'_>]) -> io::Result<()> {
        if system::LOSES_PASSED_SOCKETS {
            self.discard_confirmations();
        }
        send_with_files(&self.socket, &message.to_bytes(), files)?;
        if !system::LOSES_PASSED_SOCKETS {
            return Ok(());
        }
        let timeout = Timespec::try_from(TIMEOUT).map_err(io::Error::other)?;
        let mut events = [PollFd::new(&self.socket, PollFlags::IN)];
        if retry_on_intr(|| poll(&mut events, Some(&timeout)))? == 0 {
            return Err(ErrorKind::TimedOut.into());
        }
        let (_, size) = recv(&self.socket, &mut [0; 1], RecvFlags::DONTWAIT)?;
        if size == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }

    /// Discards the confirmations of earlier messages, which can arrive after the timeout. The next
    /// message would otherwise count as received before the starter has read it.
    fn discard_confirmations(&self) {
        let mut bytes = [0; 8];
        while recv(&self.socket, &mut bytes, RecvFlags::DONTWAIT).is_ok_and(|(_, size)| size > 0) {}
    }
}

impl AsFd for ServerStarter {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

/// Confirms to a VM that the starter has received a message, if the VM waits for it.
fn confirm(client: &UnixStream) {
    if system::LOSES_PASSED_SOCKETS {
        // The VM may have exited. If it does not read its confirmations, it harms only itself.
        let _ = send(client, &[0], SendFlags::DONTWAIT);
    }
}

/// Checks that the client has opened a directory for this access of the guest.
fn check_directory(directory: &OwnedFd, access: Access) -> io::Result<()> {
    let flags = fcntl_getfl(directory)?;
    let kind = FileType::from_raw_mode(fstat(directory)?.st_mode);
    let is_for_writes = flags.contains(OFlags::APPEND);
    let problem = if kind != FileType::Directory {
        "the passed file is not a directory"
    } else if system::is_only_reference(flags) {
        "the directory was opened with O_PATH; open it for reading"
    } else if access == Access::ReadWrite && !is_for_writes {
        "the guest may write to the directory, so open it with O_RDONLY and O_APPEND, or set \
         `read_only`"
    } else if access == Access::ReadOnly && is_for_writes {
        "the guest may only read the directory, so open it without O_APPEND"
    } else {
        return Ok(());
    };
    Err(io::Error::new(ErrorKind::InvalidInput, problem))
}

/// A request for a file server.
struct Request {
    /// The access of the guest.
    access: Access,
    /// Whether the guest can use extended attributes.
    extended_attributes: ExtendedAttributes,
    /// The directory.
    directory: OwnedFd,
    /// The socket of the server. The VM notices when all copies are closed.
    socket: UnixStream,
}

/// The connection to a VM.
struct Client {
    /// The socket for messages.
    socket: UnixStream,
    /// The branch of the VM, or `None` for the first VM.
    branch: Option<Branch>,
}

/// A file server that the starter has forked.
struct RunningServer {
    /// Refers to the process, and becomes readable when the process exits.
    process: OwnedFd,
    /// The branch of the VM that has requested the server.
    branch: Option<Branch>,
}

/// The state of the starter. `S` starts a server like [`start_server`].
struct Starter<S> {
    /// The connections to the VMs.
    clients: Vec<Client>,
    /// Becomes readable when all VMs have ended, if the host can report this.
    end_of_vms: Option<Rc<OwnedFd>>,
    /// The file servers that have not exited.
    servers: Vec<RunningServer>,
    /// The open files that the VMs share. Each connection is one, and so is each file server, so
    /// this limits the processes too.
    open_files: SharedOpenFiles,
    /// Starts a server.
    start: S,
}

/// Starts servers until all VMs have closed their connections, or until `end_of_vms` is readable.
/// `socket` is the connection to the first VM, and `privileges` are those of each server.
///
/// # Errors
///
/// Fails if the host cannot wait for messages.
pub(crate) fn serve(
    socket: UnixStream,
    end_of_vms: Option<OwnedFd>,
    barrier: Barrier,
    privileges: Privileges,
    open_files: SharedOpenFiles,
) -> io::Result<()> {
    let end_of_vms = end_of_vms.map(Rc::new);
    let end = end_of_vms.clone();
    let end = end.as_deref().map(AsFd::as_fd);
    let start = |request: &Request| start_server(request, end, barrier, privileges);
    let mut starter = Starter::new(socket, end_of_vms, open_files, start);
    while !starter.clients.is_empty() {
        starter.serve_once()?;
    }
    Ok(())
}

/// Starts a server, and returns a descriptor of its process. Returns `None` if the process has
/// exited already.
fn start_server(
    request: &Request,
    end_of_vms: Option<BorrowedFd<'_>>,
    barrier: Barrier,
    privileges: Privileges,
) -> io::Result<Option<OwnedFd>> {
    barrier.require()?;
    check_directory(&request.directory, request.access)?;
    let process = process::start(
        &request.directory,
        request.access,
        request.extended_attributes,
        &request.socket,
        end_of_vms,
        Origin::Starter(privileges),
    )?;
    match end_of(process) {
        Ok(end) => Ok(end),
        // The server is usable, so the VM must not regard the request as refused.
        Err(error) => {
            log::warn!("cannot count the server of a shared directory: {error}");
            Ok(None)
        }
    }
}

impl<S: Fn(&Request) -> io::Result<Option<OwnedFd>>> Starter<S> {
    /// Creates a starter for the first VM with the connection `socket`.
    fn new(
        socket: UnixStream,
        end_of_vms: Option<Rc<OwnedFd>>,
        open_files: SharedOpenFiles,
        start: S,
    ) -> Self {
        Self {
            clients: vec![Client {
                socket,
                branch: None,
            }],
            end_of_vms,
            servers: Vec::new(),
            open_files,
            start,
        }
    }

    /// Waits for messages and the exit of servers. Returns whether each client has sent a message
    /// or closed its connection, then whether each server has exited, and then whether all VMs have
    /// ended, if a file reports this.
    fn wait(&self, timeout: Option<&Timespec>) -> io::Result<Vec<bool>> {
        let sockets = self.clients.iter().map(|client| client.socket.as_fd());
        let processes = self.servers.iter().map(|server| server.process.as_fd());
        let mut files: Vec<_> = sockets
            .chain(processes)
            .chain(self.end_of_vms.as_deref().map(AsFd::as_fd))
            .map(|file| PollFd::from_borrowed_fd(file, PollFlags::IN))
            .collect();
        retry_on_intr(|| poll(&mut files, timeout))?;
        let events = files.iter().map(PollFd::revents);
        Ok(events.map(|events| !events.is_empty()).collect())
    }

    /// Waits for messages and the exit of servers, and handles them. Receives at most one message
    /// of each VM.
    fn serve_once(&mut self) -> io::Result<()> {
        let is_ready = self.wait(None)?;
        let (of_clients, others) = is_ready.split_at(self.clients.len());
        let (of_servers, of_vms) = others.split_at(self.servers.len());
        if of_vms.contains(&true) {
            self.clients.clear();
            return Ok(());
        }
        // The requests can then use the files of the servers that have exited.
        let mut has_exited = of_servers.iter();
        self.servers.retain(|_| has_exited.next() != Some(&true));
        // In descending order, neither a new connection nor the removal of an ended one changes the
        // index of a client that follows in this loop.
        for (index, has_message) in of_clients.iter().enumerate().rev() {
            if *has_message {
                self.receive_from(index);
            }
        }
        Ok(())
    }

    /// Receives and handles one message of the client with this index. Removes the client if its
    /// connection must end, and moves the last client to its index.
    fn receive_from(&mut self, index: usize) {
        let Some(client) = self.clients.get(index) else {
            return;
        };
        let branch = client.branch;
        match receive_message(
            &client.socket,
            "the starter of file servers",
            Message::from_bytes,
        ) {
            ReceivedMessage::Message(message, files) => {
                confirm(&client.socket);
                self.handle(message, files, branch);
            }
            ReceivedMessage::WithoutFiles(_) => confirm(&client.socket),
            ReceivedMessage::Nothing => {}
            ReceivedMessage::End(_) => drop(self.clients.swap_remove(index)),
        }
    }

    /// Handles a message of a VM in this branch.
    fn handle(&mut self, message: Message, files: Vec<OwnedFd>, branch: Option<Branch>) {
        match (message, <[OwnedFd; 2]>::try_from(files)) {
            (Message::Server(access, extended_attributes), Ok([directory, socket])) => {
                let request = Request {
                    access,
                    extended_attributes,
                    directory,
                    socket: socket.into(),
                };
                self.start(&request, branch);
            }
            (Message::Connection, Err(mut files)) => {
                if let Some(socket) = files.pop() {
                    self.connect(socket.into(), branch);
                }
            }
            _ => log::debug!("the starter of file servers ignores an invalid message"),
        }
    }

    /// Adds the connection of a new VM, which a VM in the branch `parent` has introduced. A refused
    /// connection is closed.
    fn connect(&mut self, socket: UnixStream, parent: Option<Branch>) {
        if !self.allows(parent, Purpose::Connection) {
            log::debug!(
                "the starter of file servers refuses a connection, because too many files are open"
            );
            return;
        }
        let branch = Some(self.open_files.branch_of_child(parent));
        self.clients.push(Client { socket, branch });
    }

    /// Starts a server for a VM in this branch. After an error, the closed socket informs the VM.
    fn start(&mut self, request: &Request, branch: Option<Branch>) {
        if !self.allows(branch, Purpose::Request) {
            log::error!("cannot start the server of a shared directory: too many are running");
            return;
        }
        match (self.start)(request) {
            Ok(Some(process)) => self.servers.push(RunningServer { process, branch }),
            Ok(None) => {}
            Err(error) => log::error!("cannot start the server of a shared directory: {error}"),
        }
    }

    /// Returns whether a VM of this branch can have one more file.
    fn allows(&self, branch: Option<Branch>, purpose: Purpose) -> bool {
        let clients = self.clients.iter().map(|client| client.branch);
        let servers = self.servers.iter().map(|server| server.branch);
        let usages = clients
            .chain(servers)
            .map(|branch| Usage { branch, files: 1 });
        self.open_files.allow(usages, branch, 1, purpose)
    }
}

#[cfg(test)]
mod tests;
