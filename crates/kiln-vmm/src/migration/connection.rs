//! The connection between the source and the destination of a migration.

use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use kiln_memory::IoBuffers;
use kiln_units::ByteSize;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{Errno, ioctl_fionbio};

/// The maximum wait for the other side. The guest may be paused meanwhile, and a lost host does not
/// close its connections.
const PATIENCE: Duration = Duration::from_secs(10);

/// The interval at which a wait checks for a cancellation.
const CHECK_INTERVAL: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 50_000_000,
};

/// One direction of a connection, or both. Reads and writes fail after a cancellation, and if the
/// other side does nothing for ten seconds.
#[derive(Clone, Debug)]
pub(crate) struct MigrationConnection {
    /// The socket, in non-blocking mode.
    socket: Arc<File>,
    /// Cleared when the migration is cancelled.
    is_wanted: Arc<AtomicBool>,
    /// The maximum wait for the other side.
    patience: Duration,
}

impl MigrationConnection {
    /// Uses this socket, and changes it to non-blocking mode.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the change.
    pub(crate) fn new(socket: File, is_wanted: Arc<AtomicBool>) -> io::Result<Self> {
        ioctl_fionbio(&socket, true)?;
        Ok(Self {
            socket: Arc::new(socket),
            is_wanted,
            patience: PATIENCE,
        })
    }

    /// Sends the content of all buffers, and removes them from the list.
    ///
    /// # Errors
    ///
    /// Fails if the connection or the memory fails.
    pub(super) fn send(&self, buffers: &mut IoBuffers) -> io::Result<()> {
        self.transfer_all(PollFlags::OUT, buffers, |buffers, socket| {
            buffers.write_to(socket)
        })
    }

    /// Fills all buffers with data from the connection, and removes them from the list.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails or ends early.
    pub(super) fn receive(&self, buffers: &mut IoBuffers) -> io::Result<()> {
        self.transfer_all(PollFlags::IN, buffers, |buffers, socket| {
            buffers.read_from(socket, &mut [])
        })
    }

    /// Repeats `transfer` until the list of buffers is empty.
    fn transfer_all(
        &self,
        events: PollFlags,
        buffers: &mut IoBuffers,
        mut transfer: impl FnMut(&mut IoBuffers, &File) -> io::Result<ByteSize>,
    ) -> io::Result<()> {
        while buffers.size() > ByteSize::ZERO {
            let size = self.once_ready(events, |socket| {
                transfer(buffers, socket).map(ByteSize::as_usize)
            })?;
            if size == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            buffers.advance(ByteSize::from_usize(size));
        }
        buffers.clear();
        Ok(())
    }

    /// Repeats `transfer` until the socket is ready for it.
    fn once_ready(
        &self,
        events: PollFlags,
        mut transfer: impl FnMut(&File) -> io::Result<usize>,
    ) -> io::Result<usize> {
        let mut started = None;
        loop {
            match transfer(&self.socket) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                result => return result,
            }
            if !self.is_wanted.load(Ordering::Acquire) {
                return Err(io::Error::other("the migration was cancelled"));
            }
            if started.get_or_insert_with(Instant::now).elapsed() >= self.patience {
                return Err(ErrorKind::TimedOut.into());
            }
            let mut files = [PollFd::new(&*self.socket, events)];
            match poll(&mut files, Some(&CHECK_INTERVAL)) {
                // The next attempt reports an error of the socket.
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

impl Read for MigrationConnection {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        self.once_ready(PollFlags::IN, |mut socket| socket.read(data))
    }
}

impl Write for MigrationConnection {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.once_ready(PollFlags::OUT, |mut socket| socket.write(data))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn a_cancellation_ends_a_wait() {
        let (socket, _other) = UnixStream::pair().unwrap();
        let is_wanted = Arc::new(AtomicBool::new(false));
        let socket = File::from(OwnedFd::from(socket));
        let mut connection = MigrationConnection::new(socket, is_wanted).unwrap();
        connection.read_exact(&mut [0]).unwrap_err();
        // Nobody reads, so the write fills the buffer of the socket and then waits.
        connection.write_all(&vec![1; 4 << 20]).unwrap_err();
    }

    #[test]
    fn a_silent_host_is_given_up() {
        let (socket, _silent) = UnixStream::pair().unwrap();
        let is_wanted = Arc::new(AtomicBool::new(true));
        let socket = File::from(OwnedFd::from(socket));
        let mut connection = MigrationConnection::new(socket, is_wanted).unwrap();
        connection.patience = Duration::from_millis(100);
        let error = connection.read_exact(&mut [0]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        let error = connection.write_all(&vec![1; 4 << 20]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }
}
