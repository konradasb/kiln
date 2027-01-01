//! The client end of the connection to a file server.

use std::io::{self, ErrorKind};
use std::iter;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use kiln_units::ByteSize;
use kiln_unix_socket::send_with_files;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{Errno, retry_on_intr};
use zerocopy::{FromZeros, IntoBytes};

use crate::frame::{FrameHeader, FrameKind, MAX_STATE, ReplyHeader};
use crate::process::Origin;
use crate::saved::SavedFiles;
use crate::system::{self, Barrier};
use crate::{Access, ExtendedAttributes, ServerForks, process};

/// The timeout for all exchanges except the requests of the guest.
const TIMEOUT: Duration = Duration::from_secs(5);

/// The connection to the server of a shared directory. The server exits when the connection is
/// closed, or when the VMs have ended.
///
/// The device itself sends the requests of the guest, and receives the replies in the same order.
/// The other methods require a stopped device. [`Self::save`] and [`Self::fork_server`] receive the
/// reply over a socket of its own, so the connection remains usable if they time out.
#[derive(Debug)]
pub struct Connection {
    /// The non-blocking socket.
    socket: UnixStream,
    /// Whether the server has exited or violated the protocol.
    is_lost: AtomicBool,
    /// The number of a node or a handle with which the server has started, or a smaller one.
    first_number: AtomicU64,
}

impl Connection {
    /// Starts a server for a directory in a new process. The caller must then call
    /// [`Self::restore`], also without a saved state.
    ///
    /// With [`ServerForks::Refused`], [`Self::fork_server`] fails.
    ///
    /// `end_of_vms` becomes readable when the processes of this VM and of all its forks have ended.
    /// The VMs must not be able to influence this file. Without it, the server relies on the
    /// connection.
    ///
    /// The process is a fork of the current one, so this function must be called before the guest
    /// memory exists. Afterwards, a [`ServerStarter`](crate::ServerStarter) can start a server.
    ///
    /// # Errors
    ///
    /// Fails if the host has reached its limit of processes or descriptors, or if it cannot confine
    /// the server to the directory. Also fails if the program has not [allowed
    /// forks](kiln_fork::allow_forks_with_threads) and has several threads.
    pub fn start_server(
        directory: &OwnedFd,
        access: Access,
        extended_attributes: ExtendedAttributes,
        forks: ServerForks,
        end_of_vms: Option<BorrowedFd<'_>>,
    ) -> io::Result<Self> {
        Barrier::of_this_process()?.require()?;
        kiln_fork::check_threads()?;
        let (near, far) = system::connection()?;
        process::start(
            directory,
            access,
            extended_attributes,
            &far,
            end_of_vms,
            Origin::Vm(forks),
        )?;
        Self::new(near)
    }

    /// Returns the connection over this socket.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses to make the socket non-blocking.
    pub fn new(socket: UnixStream) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            is_lost: AtomicBool::new(false),
            first_number: AtomicU64::new(0),
        })
    }

    /// Sends a saved state to the server, or an empty one for a new guest, and waits until the
    /// server is ready.
    ///
    /// # Errors
    ///
    /// Fails if the server has exited, or the state is invalid.
    pub fn restore(&self, state: Option<&SavedFiles>) -> io::Result<()> {
        // Kiln 1.0.1 and earlier save this state for a lost server. A server never does.
        let lost = SavedFiles::of_lost_server(0);
        let state = state.map(|state| if state.next_node == 0 { &lost } else { state });
        let first_number = state.map_or(0, SavedFiles::first_number);
        self.first_number.store(first_number, Ordering::Relaxed);
        let state = state.map(serde_json::to_vec).transpose()?;
        let state = state.unwrap_or_default();
        let size = u32::try_from(state.len()).unwrap_or(u32::MAX);
        if size > MAX_STATE {
            return Err(ErrorKind::FileTooLarge.into());
        }
        let header = FrameHeader::new(FrameKind::Restore, size);
        let deadline = Deadline::after(TIMEOUT);
        let sent = self.send(&header, &state, &[], deadline);
        let reply = sent.and_then(|()| receive_reply(&self.socket, deadline));
        // After an error, the position of the next reply is unknown.
        status_in(&reply.inspect_err(|error| self.lose(error))?)
    }

    /// Returns the state of the server. If the server has exited, the state has no files: after a
    /// restore the shared directory works again, but the open files of the guest do not.
    ///
    /// The saved nodes take up to `max_nodes_size` in the state. The server omits further ones, the
    /// least important ones first. The guest has to look up these files again.
    ///
    /// # Errors
    ///
    /// Fails if the server does not respond in time, or has reached its limit of open files. The
    /// server then remains usable, and handles the requests of the guest later.
    pub fn save(&self, max_nodes_size: ByteSize) -> io::Result<SavedFiles> {
        if !self.is_server_running() {
            let first_number = self.first_number.load(Ordering::Relaxed);
            return Ok(SavedFiles::of_lost_server(first_number));
        }
        let max_nodes_size = u32::try_from(max_nodes_size.as_u64()).unwrap_or(u32::MAX);
        let state = self.ask(&FrameHeader::save(max_nodes_size), &[], TIMEOUT)?;
        Ok(serde_json::from_slice(&state)?)
    }

    /// Forks the server, and returns a connection to the new one, which has the same nodes and
    /// handles.
    ///
    /// # Errors
    ///
    /// Fails if the server has exited or does not respond in time, or if the server or the host
    /// refuses the fork.
    pub fn fork_server(&self) -> io::Result<Self> {
        let (near, far) = system::connection()?;
        status_in(&self.ask(
            &FrameHeader::new(FrameKind::Fork, 0),
            &[far.as_fd()],
            TIMEOUT,
        )?)?;
        let fork = Self::new(near)?;
        let first_number = self.first_number.load(Ordering::Relaxed);
        fork.first_number.store(first_number, Ordering::Relaxed);
        Ok(fork)
    }

    /// Returns the socket, to exchange the requests of the guest and their replies.
    #[must_use]
    pub fn socket(&self) -> &UnixStream {
        &self.socket
    }

    /// Records that the server has exited or violated the protocol.
    pub fn lose(&self, reason: &dyn std::fmt::Display) {
        if !self.is_lost.swap(true, Ordering::AcqRel) {
            log::error!("the file server of a shared directory is unusable: {reason}");
        }
    }

    /// Returns whether the server has exited or violated the protocol.
    #[must_use]
    pub fn is_lost(&self) -> bool {
        self.is_lost.load(Ordering::Acquire)
    }

    /// Returns whether the server is usable. Unlike [`Self::is_lost`], this also detects an exit
    /// that no request has encountered yet.
    #[must_use]
    pub fn is_server_running(&self) -> bool {
        !system::is_closed(&self.socket) && !self.is_lost()
    }

    /// Sends a frame without a payload, and returns the payload of the reply.
    ///
    /// The server sends the reply over a new socket. A reply after the timeout therefore cannot be
    /// mistaken for that to a request of the guest.
    fn ask(
        &self,
        header: &FrameHeader,
        files: &[BorrowedFd<'_>],
        timeout: Duration,
    ) -> io::Result<Vec<u8>> {
        let deadline = Deadline::after(timeout);
        let (near, far) = system::connection()?;
        near.set_nonblocking(true)?;
        let files: Vec<_> = iter::once(far.as_fd())
            .chain(files.iter().copied())
            .collect();
        // After an error, the server may have received a part of the frame.
        self.send(header, &[], &files, deadline)
            .inspect_err(|error| self.lose(error))?;
        if system::LOSES_PASSED_SOCKETS {
            self.wait_for_reply(&near, deadline)?;
        }
        // The exit of the server closes the other copy.
        drop(far);
        receive_reply(&near, deadline).map_err(|error| match error.kind() {
            ErrorKind::TimedOut => error,
            // The server had no free descriptor for the socket.
            ErrorKind::UnexpectedEof if self.is_server_running() => Errno::MFILE.into(),
            _ => {
                self.lose(&error);
                error
            }
        })
    }

    /// Waits until a socket has a reply, or the server has exited, or until the deadline.
    fn wait_for_reply(&self, socket: &UnixStream, deadline: Deadline) -> io::Result<()> {
        /// The interval between two checks of the server.
        const INTERVAL: Timespec = Timespec {
            tv_sec: 0,
            tv_nsec: 10_000_000,
        };
        loop {
            let mut events = [PollFd::new(socket, PollFlags::IN)];
            let count = retry_on_intr(|| poll(&mut events, Some(&INTERVAL)))?;
            if count > 0 || deadline.has_passed() || !self.is_server_running() {
                return Ok(());
            }
        }
    }

    /// Sends a frame, with files.
    fn send(
        &self,
        header: &FrameHeader,
        payload: &[u8],
        files: &[BorrowedFd<'_>],
        deadline: Deadline,
    ) -> io::Result<()> {
        let mut files = files;
        for mut bytes in [header.as_bytes(), payload] {
            while !bytes.is_empty() {
                let count = deadline.retry(&self.socket, PollFlags::OUT, || {
                    send_with_files(&self.socket, bytes, files)
                })?;
                files = &[];
                bytes = bytes.get(count..).unwrap_or_default();
            }
        }
        Ok(())
    }
}

impl AsFd for Connection {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

/// Receives a reply, and returns its payload.
fn receive_reply(socket: &UnixStream, deadline: Deadline) -> io::Result<Vec<u8>> {
    let mut reply = ReplyHeader::new_zeroed();
    receive(socket, reply.as_mut_bytes(), deadline)?;
    if reply.size > MAX_STATE {
        return Err(ErrorKind::InvalidData.into());
    }
    let size = usize::try_from(reply.size).map_err(io::Error::other)?;
    let mut payload = vec![0; size];
    receive(socket, &mut payload, deadline)?;
    Ok(payload)
}

/// Fills the buffer from the socket.
fn receive(mut socket: &UnixStream, mut bytes: &mut [u8], deadline: Deadline) -> io::Result<()> {
    while !bytes.is_empty() {
        let count = deadline.retry(socket, PollFlags::IN, || io::Read::read(&mut socket, bytes))?;
        if count == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        bytes = bytes.get_mut(count..).unwrap_or_default();
    }
    Ok(())
}

/// The deadline of an exchange.
#[derive(Clone, Copy, Debug)]
struct Deadline(Option<Instant>);

impl Deadline {
    /// Returns the deadline after this duration.
    fn after(duration: Duration) -> Self {
        Self(Instant::now().checked_add(duration))
    }

    /// Returns whether it has passed.
    fn has_passed(self) -> bool {
        self.0.is_none_or(|end| end <= Instant::now())
    }

    /// Repeats a system call until it no longer fails for lack of data or room.
    fn retry(
        self,
        socket: &UnixStream,
        event: PollFlags,
        mut call: impl FnMut() -> io::Result<usize>,
    ) -> io::Result<usize> {
        loop {
            match call() {
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => self.wait(socket, event)?,
                result => return result,
            }
        }
    }

    /// Waits for an event of the socket.
    fn wait(self, socket: &UnixStream, event: PollFlags) -> io::Result<()> {
        let now = Instant::now();
        let left = self.0.unwrap_or(now).saturating_duration_since(now);
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        let left = Timespec::try_from(left).map_err(io::Error::other)?;
        match poll(&mut [PollFd::new(socket, event)], Some(&left)) {
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

/// Returns the result in a payload that contains nothing else.
fn status_in(payload: &[u8]) -> io::Result<()> {
    let status = payload.try_into().map(i32::from_ne_bytes);
    match status {
        Ok(0) => Ok(()),
        Ok(error) => Err(io::Error::from_raw_os_error(error)),
        Err(_) => Err(ErrorKind::InvalidData.into()),
    }
}

#[cfg(test)]
mod tests;
