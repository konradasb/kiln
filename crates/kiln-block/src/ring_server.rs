//! The process that creates the `io_uring` instances of a confined VM.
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
//! The server also serves all forks of the VM, which inherit the filter and the socket. It ends when
//! all of them have closed the socket. A message comes from a VM whose guest may have taken it over:
//! the only effect of any message is a ring that can access the files in it.

use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};

use kiln_confinement::{Confinement, ThreadKind, TrapListener, TrappedCall};
use kiln_unix_socket::receive_with_files;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{Errno, retry_on_intr};
use rustix::net::{AddressFamily, SendFlags, SocketFlags, SocketType, send, socketpair};
use rustix::process::setsid;
use rustix::stdio::{dup2_stdin, dup2_stdout};
use rustix::thread::{CapabilitySet, CapabilitySets, set_capabilities, set_name};
use zerocopy::IntoBytes;

use crate::disk_ring;

/// The maximum number of requests without a system call. A VM sends one request at a time for itself.
const MAX_REQUESTS: usize = 64;

/// The size of a message.
const MESSAGE_SIZE: usize = 7;

/// A message to the server.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Message {
    /// Passes the listener for the system calls. It is the only file.
    Listener,
    /// Announces a call of `io_uring_setup`. The first file is a socket for the description of the
    /// ring, and the others are the files of the disk.
    Ring {
        /// The thread that will call.
        thread: u32,
        /// The minimum number of entries.
        size: u16,
    },
}

impl Message {
    /// Returns the message as bytes.
    pub(crate) fn to_bytes(self) -> [u8; MESSAGE_SIZE] {
        let (kind, thread, size) = match self {
            Self::Listener => (0, 0, 0),
            Self::Ring { thread, size } => (1, thread, size),
        };
        let ([t0, t1, t2, t3], [s0, s1]) = (thread.to_le_bytes(), size.to_le_bytes());
        [kind, t0, t1, t2, t3, s0, s1]
    }

    /// Returns the message in `bytes`, if it is valid.
    fn from_bytes(bytes: [u8; MESSAGE_SIZE]) -> Option<Self> {
        let [kind, t0, t1, t2, t3, s0, s1] = bytes;
        match kind {
            0 => Some(Self::Listener),
            1 => Some(Self::Ring {
                thread: u32::from_le_bytes([t0, t1, t2, t3]),
                size: u16::from_le_bytes([s0, s1]),
            }),
            _ => None,
        }
    }
}

/// A request for a ring.
struct Request {
    /// The thread that will call `io_uring_setup`.
    thread: u32,
    /// The minimum number of entries.
    size: u16,
    /// The socket for the description of the ring.
    answer: OwnedFd,
    /// The files of the disk.
    files: Vec<OwnedFd>,
}

/// The state of the server.
struct Server {
    /// The socket for messages.
    socket: OwnedFd,
    /// The listener for the system calls, once it has been received.
    listener: Option<TrapListener>,
    /// The requests whose system call has not arrived yet.
    requests: VecDeque<Request>,
}

/// Starts the server in a new process. Returns the socket for messages.
///
/// # Errors
///
/// Fails if the host cannot create a process.
pub(crate) fn start() -> io::Result<OwnedFd> {
    let (client, socket) = socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )?;
    let kept = [socket.as_raw_fd()];
    let main = || match socket.try_clone().and_then(run) {
        Ok(()) => 0,
        Err(error) => {
            log::error!("the ring server has failed: {error}");
            1
        }
    };
    // SAFETY: the child uses only the descriptor in `kept`, and allocates memory, which the
    // allocator of Kiln supports after a fork. It needs no other thread.
    unsafe { kiln_fork::fork(&kept, main) }?;
    Ok(client)
}

/// Confines this process, and answers requests until all VMs have closed the socket.
fn run(socket: OwnedFd) -> io::Result<()> {
    set_name(c"kiln-rings")?;
    // Signals from the terminal are for the VM.
    setsid()?;
    // Other programs may wait until all copies of the VM's input and output are closed.
    dup2_stdin(&socket)?;
    dup2_stdout(&socket)?;
    let none = CapabilitySet::empty();
    set_capabilities(
        None,
        CapabilitySets {
            effective: none,
            permitted: none,
            inheritable: none,
        },
    )?;
    Confinement::new(ThreadKind::RingServer)?.apply()?;
    let mut server = Server {
        socket,
        listener: None,
        requests: VecDeque::new(),
    };
    while server.serve_once()? {}
    Ok(())
}

impl Server {
    /// Waits for a message or a system call, and handles it. Returns false if all VMs have closed
    /// the socket.
    fn serve_once(&mut self) -> io::Result<bool> {
        let (has_message, calls) = self.wait()?;
        if has_message {
            return self.receive_message();
        }
        // No thread has the filter any more, which the kernel would report without end.
        if calls.contains(PollFlags::HUP) {
            self.listener = None;
        }
        if calls.contains(PollFlags::IN)
            && let Some(listener) = &self.listener
            && let Some(call) = listener.receive()?
        {
            let request = self.request_of(call.thread())?;
            // A message does not replace the listener.
            let Some(listener) = &self.listener else {
                return Ok(true);
            };
            let result = answer(listener, &call, request);
            // The thread may have ended in the meantime.
            if let Err(error) = result {
                log::debug!("cannot answer a request for a ring: {error}");
                let _ = listener.refuse(&call, &error);
            }
        }
        Ok(true)
    }

    /// Returns the request that belongs to a system call of `thread`.
    ///
    /// The request precedes the call, but the server can notice the call first: `poll` checks the
    /// socket before the listener, and both can arrive in between. All pending messages are therefore
    /// received here.
    fn request_of(&mut self, thread: u32) -> io::Result<Option<Request>> {
        while self.has_message()? && self.receive_message()? {}
        let mut requests = self.requests.iter();
        let position = requests.position(|request| request.thread == thread);
        Ok(position.and_then(|position| self.requests.remove(position)))
    }

    /// Returns whether there is a message, or the end of the connection.
    fn has_message(&self) -> io::Result<bool> {
        let mut socket = [PollFd::new(&self.socket, PollFlags::IN)];
        let count = retry_on_intr(|| poll(&mut socket, Some(&Timespec::default())))?;
        Ok(count > 0)
    }

    /// Waits. Returns whether there is a message, or the end of the connection, and the events of the
    /// listener.
    fn wait(&self) -> io::Result<(bool, PollFlags)> {
        let socket = PollFd::new(&self.socket, PollFlags::IN);
        let listener = self.listener.as_ref();
        let listener = listener.map(|listener| PollFd::new(listener, PollFlags::IN));
        let mut files: Vec<_> = [socket].into_iter().chain(listener).collect();
        match poll(&mut files, None) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
        let mut events = files.iter().map(PollFd::revents);
        let has_message = events.next().is_some_and(|events| !events.is_empty());
        Ok((has_message, events.next().unwrap_or(PollFlags::empty())))
    }

    /// Receives one message. Returns false at the end of the connection.
    fn receive_message(&mut self) -> io::Result<bool> {
        let mut bytes = [0; MESSAGE_SIZE];
        let mut files = Vec::new();
        let size = match receive_with_files(&self.socket, &mut bytes, &mut files) {
            Ok(size) => size,
            // The sender receives an error for its system call.
            Err(error) if error.kind() == ErrorKind::InvalidData => return Ok(true),
            Err(error) => return Err(error),
        };
        if size == 0 {
            return Ok(false);
        }
        let mut files = files.into_iter();
        match (Message::from_bytes(bytes), files.next()) {
            // A second listener would come from a thread that the guest has taken over.
            (Some(Message::Listener), Some(file)) if self.listener.is_none() => {
                self.listener = Some(file.into());
            }
            (Some(Message::Ring { thread, size }), Some(answer)) => {
                // An earlier request of this thread has failed before its system call.
                self.requests.retain(|request| request.thread != thread);
                if self.requests.len() >= MAX_REQUESTS {
                    self.requests.pop_front();
                }
                self.requests.push_back(Request {
                    thread,
                    size,
                    answer,
                    files: files.collect(),
                });
            }
            _ => log::debug!("the ring server ignores an invalid message"),
        }
        Ok(true)
    }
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
mod tests {
    use std::fs::File;

    use kiln_unix_socket::send_with_files;

    use super::*;

    #[test]
    fn a_call_finds_its_request_among_unread_messages() {
        let (client, socket) = socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        let mut server = Server {
            socket,
            listener: None,
            requests: VecDeque::new(),
        };
        assert!(server.request_of(1).unwrap().is_none());
        let file = File::open("/dev/null").unwrap();
        for (thread, size) in [(1, 8), (2, 16), (1, 32)] {
            let message = Message::Ring { thread, size }.to_bytes();
            send_with_files(&client, &message, &[file.as_fd()]).unwrap();
        }
        // The latest request of the thread counts.
        assert_eq!(server.request_of(1).unwrap().unwrap().size, 32);
        assert!(server.request_of(1).unwrap().is_none());
        assert_eq!(server.request_of(2).unwrap().unwrap().size, 16);
        drop(client);
        assert!(server.request_of(2).unwrap().is_none());
    }
}
