//! Streams with a deadline and a cancellation.
//!
//! The timeouts of a socket apply to each read and write separately, so a peer that sends one byte
//! now and then could take forever. Here, all reads and writes share one deadline.
//!
//! A cancellation is a file that becomes readable. A wait for the stream can include such a file,
//! so a cancellation takes effect at once.

use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_unix_socket::{SocketOwner, connect_now, send_with_files};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use thiserror::Error;

/// The interval between two attempts to connect to a process with a full accept queue. The system
/// cannot report free space in the queue.
const INTERVAL: Duration = Duration::from_millis(1);

/// The maximum timeout of one system call. macOS refuses timeouts of more than 24 days.
const MAX_TIMEOUT: Duration = Duration::from_hours(24);

/// The conditions that end the use of a stream early.
#[derive(Clone, Debug, Default)]
pub(crate) struct Limits {
    /// The deadline, if any.
    pub(crate) deadline: Option<Instant>,
    /// A file that is readable after the cancellation.
    pub(crate) cancellation: Option<Arc<OwnedFd>>,
}

/// The cause of an I/O error after a cancellation.
#[derive(Debug, Error)]
#[error("the request was cancelled")]
struct Cancelled;

/// A stream with a deadline and a cancellation. The deadline has no effect on a stream in blocking
/// mode.
#[derive(Debug)]
pub(crate) struct TimedStream<S> {
    /// The stream.
    stream: S,
    /// The deadline and the cancellation.
    limits: Limits,
}

impl Limits {
    /// Returns limits with only a deadline.
    pub(crate) fn until(deadline: Option<Instant>) -> Self {
        Self {
            deadline,
            cancellation: None,
        }
    }

    /// Returns the limits of the first of several consecutive attempts, which leaves an equal share
    /// of the time to each of the others.
    #[cfg(feature = "tls")]
    pub(crate) fn of_first_attempt(&self, count: usize) -> Self {
        let now = Instant::now();
        let count = u32::try_from(count).unwrap_or(u32::MAX).max(1);
        let share = |deadline: Instant| now + deadline.saturating_duration_since(now) / count;
        Self {
            deadline: self.deadline.map(share),
            cancellation: self.cancellation.clone(),
        }
    }

    /// Returns whether neither a deadline nor a cancellation can end the use of the stream.
    pub(crate) fn is_unlimited(&self) -> bool {
        self.deadline.is_none() && self.cancellation.is_none()
    }

    /// Returns an error after the cancellation.
    fn check_cancellation(&self) -> io::Result<()> {
        let Some(cancellation) = &self.cancellation else {
            return Ok(());
        };
        let mut files = [PollFd::new(cancellation, PollFlags::IN)];
        match poll(&mut files, Some(&Timespec::default())) {
            Ok(0) | Err(Errno::INTR) => Ok(()),
            Ok(_) => Err(io::Error::other(Cancelled)),
            Err(error) => Err(error.into()),
        }
    }

    /// Returns an error after the deadline.
    fn check_deadline(&self) -> io::Result<()> {
        match self.deadline {
            Some(deadline) if Instant::now() >= deadline => Err(ErrorKind::TimedOut.into()),
            _ => Ok(()),
        }
    }

    /// Waits for the time between two attempts. Fails at the deadline or the cancellation.
    pub(crate) fn pause(&self, duration: Duration) -> io::Result<()> {
        let end = Instant::now() + duration;
        loop {
            self.check_cancellation()?;
            self.check_deadline()?;
            let end = self.deadline.map_or(end, |deadline| deadline.min(end));
            let remaining = end.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return self.check_deadline();
            }
            let cancellation = self.cancellation.as_ref();
            let mut files =
                Vec::from_iter(cancellation.map(|file| PollFd::new(file, PollFlags::IN)));
            match poll(&mut files, Timespec::try_from(remaining).ok().as_ref()) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Waits for an event of a stream, at most until the deadline or the cancellation. An error of
    /// the stream is an event too, and the next action of the caller returns it.
    pub(crate) fn wait(&self, stream: impl AsFd, event: PollFlags) -> io::Result<()> {
        loop {
            let timeout = match self.deadline {
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(ErrorKind::TimedOut.into());
                    }
                    Timespec::try_from(remaining.min(MAX_TIMEOUT)).ok()
                }
                None => None,
            };
            let mut files = vec![PollFd::new(&stream, event)];
            let cancellation = self.cancellation.as_ref();
            files.extend(cancellation.map(|file| PollFd::new(file, PollFlags::IN)));
            match poll(&mut files, timeout.as_ref()) {
                // The caller may block if it continues before the event.
                Ok(0) | Err(Errno::INTR) => {}
                Ok(_) => return self.check_cancellation(),
                Err(error) => return Err(error.into()),
            }
        }
    }
}

/// Returns whether an I/O error is the result of a cancellation.
pub(crate) fn is_cancellation(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(<dyn std::error::Error + Send + Sync>::is::<Cancelled>)
}

/// Returns whether a write failed because the peer had closed the connection. Data that the peer
/// has sent before can still be read.
pub(crate) fn is_closed_by_peer(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        // macOS returns the last one if the peer closes the connection at the same time.
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::NotConnected
    )
}

impl<S> TimedStream<S> {
    /// Adds limits to a stream.
    pub(crate) fn new(stream: S, limits: Limits) -> Self {
        Self { stream, limits }
    }

    /// Removes the deadline, for a stream that lasts for as long as its VM.
    pub(crate) fn remove_deadline(&mut self) {
        self.limits.deadline = None;
    }

    /// Returns the stream, still in non-blocking mode.
    pub(crate) fn into_inner(self) -> S {
        self.stream
    }
}

impl TimedStream<UnixStream> {
    /// Connects to a Unix socket, if its process has the user of the socket. The process there may
    /// be stopped, or so busy that its accept queue is full.
    pub(crate) fn connect(socket: &Path, limits: Limits) -> io::Result<Self> {
        let owner = SocketOwner::of(socket)?;
        let stream = loop {
            match connect_now(socket).map(UnixStream::from) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => limits.pause(INTERVAL)?,
                result => break result?,
            }
        };
        owner.check(&stream)?;
        Ok(Self::new(stream, limits))
    }

    /// Returns the socket in blocking mode, without a deadline.
    pub(crate) fn into_blocking(self) -> io::Result<UnixStream> {
        let stream = self.into_inner();
        stream.set_nonblocking(false)?;
        Ok(stream)
    }

    /// Ends the sending direction, and replaces the limits.
    pub(crate) fn finish_sending(&mut self, limits: Limits) -> io::Result<()> {
        self.limits = limits;
        self.stream.shutdown(Shutdown::Write)
    }

    /// Sends bytes, and open files together with the first of them.
    pub(crate) fn write_with_files(
        &mut self,
        bytes: &[u8],
        files: &[BorrowedFd<'_>],
    ) -> io::Result<()> {
        let sent = self.when_ready(PollFlags::OUT, |stream| {
            send_with_files(stream, bytes, files)
        })?;
        self.write_all(bytes.get(sent..).unwrap_or_default())
    }
}

impl<S: AsFd> TimedStream<S> {
    /// Waits for an event, at most until the deadline or the cancellation.
    pub(crate) fn wait(&self, event: PollFlags) -> io::Result<()> {
        self.limits.wait(&self.stream, event)
    }

    /// Repeats an action until it does not have to wait. The check for a cancellation comes first,
    /// because a stream that is faster than the use of its data never waits.
    fn when_ready<T>(
        &mut self,
        event: PollFlags,
        mut action: impl FnMut(&mut S) -> io::Result<T>,
    ) -> io::Result<T> {
        self.limits.check_cancellation()?;
        loop {
            match action(&mut self.stream) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    self.limits.wait(&self.stream, event)?;
                }
                result => return result,
            }
        }
    }
}

impl<S: Read + AsFd> Read for TimedStream<S> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // A peer that sends without a pause could otherwise extend the deadline.
        self.limits.check_deadline()?;
        self.when_ready(PollFlags::IN, |stream| stream.read(buffer))
    }
}

impl<S: Write + AsFd> Write for TimedStream<S> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.when_ready(PollFlags::OUT, |stream| stream.write(bytes))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.when_ready(PollFlags::OUT, Write::flush)
    }
}

/// Returns the deadline after a timeout, or `None` if the clock cannot represent it.
pub(crate) fn deadline_after(timeout: Duration) -> Option<Instant> {
    Instant::now().checked_add(timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn available_data_does_not_extend_the_deadline() {
        let (stream, mut peer) = UnixStream::pair().unwrap();
        peer.write_all(b"data").unwrap();
        let mut stream = TimedStream::new(stream, Limits::until(Some(Instant::now())));
        let error = stream.read(&mut [0; 4]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        stream.remove_deadline();
        assert_eq!(stream.read(&mut [0; 8]).unwrap(), 4);
    }

    #[test]
    fn a_pause_ends_at_the_deadline_or_the_cancellation() {
        let started = Instant::now();
        Limits::default().pause(Duration::from_millis(5)).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(5));
        let limits = Limits::until(Some(Instant::now() + Duration::from_millis(5)));
        let error = limits.pause(Duration::from_hours(1)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        let (cancellation, trigger) = io::pipe().unwrap();
        let limits = Limits {
            deadline: None,
            cancellation: Some(Arc::new(cancellation.into())),
        };
        drop(trigger);
        let error = limits.pause(Duration::from_hours(1)).unwrap_err();
        assert!(is_cancellation(&error), "{error}");
    }

    #[test]
    fn a_deadline_can_be_in_the_distant_future() {
        let (stream, mut peer) = UnixStream::pair().unwrap();
        peer.write_all(b"data").unwrap();
        let limits = Limits::until(Some(Instant::now() + Duration::from_hours(24 * 365)));
        limits.wait(&stream, PollFlags::IN).unwrap();
    }
}
