//! The client end of the connection to a file server.

use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use kiln_unix_socket::send_with_files;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use zerocopy::{FromZeros, IntoBytes};

use crate::frame::{FrameHeader, FrameKind, MAX_STATE, ReplyHeader};
use crate::saved::SavedFiles;
use crate::{Access, ExtendedAttributes, process};

/// The timeout for all exchanges except the requests of the guest.
const TIMEOUT: Duration = Duration::from_secs(5);

/// The connection to the server of a shared directory. The server exits when the connection is
/// closed.
///
/// The device itself sends the requests of the guest. The other methods require a stopped device,
/// because replies arrive in the order of the requests.
#[derive(Debug)]
pub struct Connection {
    /// The non-blocking socket.
    socket: UnixStream,
    /// Whether the server has exited or violated the protocol.
    is_lost: AtomicBool,
}

impl Connection {
    /// Starts a server for a directory in a new process. The caller must then call
    /// [`Self::restore`], also without a saved state.
    ///
    /// The process is a fork of the current one, so this function must be called before the guest
    /// memory exists.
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
    ) -> io::Result<Self> {
        let (near, far) = UnixStream::pair()?;
        process::start(directory, access, extended_attributes, &far)?;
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
        })
    }

    /// Sends a saved state to the server, or an empty one for a new guest, and waits until the
    /// server is ready.
    ///
    /// # Errors
    ///
    /// Fails if the server has exited, or the state is invalid.
    pub fn restore(&self, state: Option<&SavedFiles>) -> io::Result<()> {
        let state = state.map(serde_json::to_vec).transpose()?;
        let state = state.unwrap_or_default();
        let size = u32::try_from(state.len()).unwrap_or(u32::MAX);
        if size > MAX_STATE {
            return Err(ErrorKind::FileTooLarge.into());
        }
        status_in(&self.exchange(FrameKind::Restore, size, &state, &[])?)
    }

    /// Returns the state of the server. If the server has exited, the state is empty: after a
    /// restore the shared directory works again, but the open files of the guest do not.
    ///
    /// # Errors
    ///
    /// Fails if the server does not respond in time.
    pub fn save(&self) -> io::Result<SavedFiles> {
        if self.is_lost() {
            return Ok(SavedFiles::default());
        }
        let state = self.exchange(FrameKind::Save, 0, &[], &[])?;
        Ok(serde_json::from_slice(&state)?)
    }

    /// Forks the server, and returns a connection to the new one, which has the same nodes and
    /// handles.
    ///
    /// # Errors
    ///
    /// Fails if the server has exited, or the host refuses the fork.
    pub fn fork_server(&self) -> io::Result<Self> {
        let (near, far) = UnixStream::pair()?;
        status_in(&self.exchange(FrameKind::Fork, 0, &[], &[far.as_fd()])?)?;
        Self::new(near)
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
        // The host reports a closed connection without being asked for it.
        let mut socket = [PollFd::new(&self.socket, PollFlags::empty())];
        let is_open = poll(&mut socket, Some(&Timespec::default())).is_ok()
            && !socket[0].revents().contains(PollFlags::HUP);
        is_open && !self.is_lost()
    }

    /// Sends a frame, with files, and returns the payload of the reply.
    fn exchange(
        &self,
        kind: FrameKind,
        size: u32,
        payload: &[u8],
        files: &[BorrowedFd<'_>],
    ) -> io::Result<Vec<u8>> {
        let deadline = Deadline::after(TIMEOUT);
        let result = self.try_to_exchange(&FrameHeader::new(kind, size), payload, files, deadline);
        // After an error, the position of the next reply is unknown.
        result.inspect_err(|error| self.lose(error))
    }

    /// Sends a frame as [`Self::exchange`] does, but does not record errors.
    fn try_to_exchange(
        &self,
        header: &FrameHeader,
        payload: &[u8],
        files: &[BorrowedFd<'_>],
        deadline: Deadline,
    ) -> io::Result<Vec<u8>> {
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
        let mut reply = ReplyHeader::new_zeroed();
        self.receive(reply.as_mut_bytes(), deadline)?;
        if reply.size > MAX_STATE {
            return Err(ErrorKind::InvalidData.into());
        }
        let size = usize::try_from(reply.size).map_err(io::Error::other)?;
        let mut payload = vec![0; size];
        self.receive(&mut payload, deadline)?;
        Ok(payload)
    }

    /// Fills the buffer from the socket.
    fn receive(&self, mut bytes: &mut [u8], deadline: Deadline) -> io::Result<()> {
        while !bytes.is_empty() {
            let count = deadline.retry(&self.socket, PollFlags::IN, || {
                io::Read::read(&mut &self.socket, bytes)
            })?;
            if count == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            bytes = bytes.get_mut(count..).unwrap_or_default();
        }
        Ok(())
    }
}

impl AsFd for Connection {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

/// The deadline of an exchange.
#[derive(Clone, Copy, Debug)]
struct Deadline(Option<Instant>);

impl Deadline {
    /// Returns the deadline after this duration.
    fn after(duration: Duration) -> Self {
        Self(Instant::now().checked_add(duration))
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
