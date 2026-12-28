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

use std::io::{self, ErrorKind};
use std::mem;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;

use kiln_unix_socket::{receive_with_files, send_with_files};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{FileType, OFlags, fcntl_getfl, fstat};
use rustix::io::retry_on_intr;

use crate::process::{self, Barrier};
use crate::server::Privileges;
use crate::{Access, Connection, ExtendedAttributes};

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
/// VMs that use it have closed their connections.
#[derive(Debug)]
pub struct ServerStarter {
    /// The socket for messages.
    socket: UnixStream,
    /// The means to confine a server.
    barrier: Barrier,
}

impl ServerStarter {
    /// Starts the process. It is a fork of the current one, so this function must be called before
    /// the allocation of the guest memory, or while the memory is excluded from forks.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a process, or if the program has not [allowed
    /// forks](kiln_fork::allow_forks_with_threads) and has several threads.
    pub fn start() -> io::Result<Self> {
        let barrier = Barrier::of_this_process()?;
        let (near, far) = UnixStream::pair()?;
        process::start_starter(far, barrier)?;
        Ok(Self {
            socket: near,
            barrier,
        })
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
        let (near, far) = UnixStream::pair()?;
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

    /// Sends a message with files.
    fn send(&self, message: Message, files: &[BorrowedFd<'_>]) -> io::Result<()> {
        send_with_files(&self.socket, &message.to_bytes(), files).map(drop)
    }
}

impl AsFd for ServerStarter {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

/// Checks that the client has opened a directory for this access of the guest.
fn check_directory(directory: &OwnedFd, access: Access) -> io::Result<()> {
    let flags = fcntl_getfl(directory)?;
    let kind = FileType::from_raw_mode(fstat(directory)?.st_mode);
    let is_for_writes = flags.contains(OFlags::APPEND);
    let problem = if kind != FileType::Directory {
        "the passed file is not a directory"
    } else if flags.contains(OFlags::PATH) {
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

/// Starts servers until all VMs have closed their connections. `socket` is the connection to the
/// first VM, and `privileges` are those of each server.
///
/// # Errors
///
/// Fails if the host cannot wait for messages.
pub(crate) fn serve(
    socket: UnixStream,
    barrier: Barrier,
    privileges: Privileges,
) -> io::Result<()> {
    let mut clients = vec![socket];
    while !clients.is_empty() {
        let mut files: Vec<_> = clients
            .iter()
            .map(|client| PollFd::new(client, PollFlags::IN))
            .collect();
        retry_on_intr(|| poll(&mut files, None))?;
        let events: Vec<_> = files.iter().map(PollFd::revents).collect();
        // New connections are added to the empty list.
        for (client, events) in mem::take(&mut clients).into_iter().zip(events) {
            if !events.is_empty() {
                let Some((message, files)) = receive(&client) else {
                    continue;
                };
                match (message, <[OwnedFd; 2]>::try_from(files)) {
                    (Message::Server(access, attributes), Ok([directory, socket])) => {
                        let socket = socket.into();
                        let started = barrier
                            .require()
                            .and_then(|()| check_directory(&directory, access))
                            .and_then(|()| {
                                let own = Some(privileges);
                                process::start(&directory, access, attributes, &socket, own)
                            });
                        // The closed socket informs the VM.
                        if let Err(error) = started {
                            log::error!("cannot start the server of a shared directory: {error}");
                        }
                    }
                    (Message::Connection, Err(mut files)) => {
                        clients.extend(files.pop().map(UnixStream::from));
                    }
                    _ => log::debug!("the starter of file servers ignores an invalid message"),
                }
            }
            clients.push(client);
        }
    }
    Ok(())
}

/// Receives a message with its files. Returns `None` if the connection must end.
fn receive(client: &UnixStream) -> Option<(Message, Vec<OwnedFd>)> {
    let mut bytes = [0; MESSAGE_SIZE];
    let mut files = Vec::new();
    // The sender writes each message at once, so a partial message is invalid.
    match receive_with_files(client, &mut bytes, &mut files) {
        Ok(0) => None,
        Ok(MESSAGE_SIZE) => Some((Message::from_bytes(bytes)?, files)),
        Ok(_) => {
            log::debug!("the starter of file servers has received an incomplete message");
            None
        }
        Err(error) => {
            log::debug!("the starter of file servers cannot receive a message: {error}");
            None
        }
    }
}
