//! The connection between the source and the destination of a migration.

use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use kiln_memory::IoBuffers;
use kiln_units::ByteSize;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{Errno, ioctl_fionbio};

use crate::system;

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
    /// Another way to cancel the migration.
    cancellation: Option<Arc<Cancellation>>,
    /// The maximum wait for the other side.
    patience: Duration,
}

/// The cancellation of a migration by a file.
#[derive(Debug)]
pub(super) struct Cancellation {
    /// The file, which is readable once the migration is cancelled.
    file: OwnedFd,
    /// Whether the migration can no longer be cancelled.
    is_too_late: AtomicBool,
}

impl Cancellation {
    /// Returns the cancellation by this file.
    pub(super) fn new(file: OwnedFd) -> Self {
        Self {
            file,
            is_too_late: AtomicBool::new(false),
        }
    }

    /// Ignores the file from now on.
    pub(super) fn end(&self) {
        self.is_too_late.store(true, Ordering::Release);
    }

    /// Returns the file, if the migration can still be cancelled.
    fn file(&self) -> Option<&OwnedFd> {
        (!self.is_too_late.load(Ordering::Acquire)).then_some(&self.file)
    }

    /// Returns whether the migration is cancelled, without a wait.
    fn is_requested(&self) -> io::Result<bool> {
        let Some(file) = self.file() else {
            return Ok(false);
        };
        let mut files = [PollFd::new(file, PollFlags::IN)];
        match poll(&mut files, Some(&Timespec::default())) {
            Ok(count) => Ok(count > 0),
            // The next read checks the file again.
            Err(Errno::INTR) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
}

impl MigrationConnection {
    /// Uses this socket, and changes it to non-blocking mode.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the change.
    pub(crate) fn new(socket: File, is_wanted: Arc<AtomicBool>) -> io::Result<Self> {
        ioctl_fionbio(&socket, true)?;
        if let Err(error) = system::prepare_for_transfer(&socket) {
            log::debug!("the migration has small socket buffers: {error}");
        }
        Ok(Self {
            socket: Arc::new(socket),
            is_wanted,
            cancellation: None,
            patience: PATIENCE,
        })
    }

    /// Changes the maximum wait for the other side.
    #[cfg(test)]
    pub(crate) fn with_patience(self, patience: Duration) -> Self {
        Self { patience, ..self }
    }

    /// Also ends each read, and each wait for the other side, after this cancellation. A write
    /// without a wait still succeeds, so that the other side can learn the reason.
    pub(super) fn cancelled_by(self, cancellation: Option<Arc<Cancellation>>) -> Self {
        Self {
            cancellation,
            ..self
        }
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
        let cancelled = || io::Error::other("the migration was cancelled");
        // A source that always has data would never cause a wait.
        if events == PollFlags::IN
            && let Some(cancellation) = &self.cancellation
            && cancellation.is_requested()?
        {
            return Err(cancelled());
        }
        let mut started = None;
        loop {
            match transfer(&self.socket) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                result => return result,
            }
            if !self.is_wanted.load(Ordering::Acquire) {
                return Err(cancelled());
            }
            if started.get_or_insert_with(Instant::now).elapsed() >= self.patience {
                return Err(ErrorKind::TimedOut.into());
            }
            let mut files = vec![PollFd::new(&*self.socket, events)];
            let cancellation = self.cancellation.as_deref().and_then(Cancellation::file);
            files.extend(cancellation.map(|file| PollFd::new(file, PollFlags::IN)));
            match poll(&mut files, Some(&CHECK_INTERVAL)) {
                // The next attempt reports an error of the socket.
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
            if files.iter().skip(1).any(|file| !file.revents().is_empty()) {
                return Err(cancelled());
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
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn a_cancellation_ends_a_wait() {
        let (socket, _other) = UnixStream::pair().unwrap();
        let is_wanted = Arc::new(AtomicBool::new(false));
        let socket = File::from(OwnedFd::from(socket));
        let mut connection = MigrationConnection::new(socket, is_wanted).unwrap();
        // Without the cancellation, both would fail with `TimedOut`.
        let error = connection.read_exact(&mut [0]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Other);
        // Nobody reads, so the write fills the buffer of the socket and then waits.
        let error = connection.write_all(&vec![1; 4 << 20]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Other);
    }

    #[test]
    fn a_readable_file_ends_a_wait() {
        let (socket, _silent) = UnixStream::pair().unwrap();
        let (cancellation, mut canceller) = UnixStream::pair().unwrap();
        let is_wanted = Arc::new(AtomicBool::new(true));
        let socket = File::from(OwnedFd::from(socket));
        let connection = MigrationConnection::new(socket, is_wanted).unwrap();
        let cancellation = Arc::new(Cancellation::new(cancellation.into()));
        let mut connection = connection.cancelled_by(Some(Arc::clone(&cancellation)));
        canceller.write_all(&[1]).unwrap();
        let error = connection.read_exact(&mut [0]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Other);
        let error = connection.write_all(&vec![1; 4 << 20]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Other);

        cancellation.end();
        connection.patience = Duration::from_millis(100);
        let error = connection.read_exact(&mut [0]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }

    #[test]
    fn a_readable_file_ends_the_transfer_from_a_fast_source() {
        let (socket, mut source) = UnixStream::pair().unwrap();
        let (cancellation, mut canceller) = UnixStream::pair().unwrap();
        let is_wanted = Arc::new(AtomicBool::new(true));
        let socket = File::from(OwnedFd::from(socket));
        let connection = MigrationConnection::new(socket, is_wanted).unwrap();
        let cancellation = Arc::new(Cancellation::new(cancellation.into()));
        let mut connection = connection.cancelled_by(Some(Arc::clone(&cancellation)));
        // The connection always has data, so no read has to wait.
        source.write_all(&[1; 3]).unwrap();
        connection.read_exact(&mut [0]).unwrap();
        canceller.write_all(&[1]).unwrap();
        let error = connection.read_exact(&mut [0]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Other);
        // The source still receives the reason.
        connection.write_all(&[1]).unwrap();

        cancellation.end();
        connection.read_exact(&mut [0]).unwrap();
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
