//! The writes to standard error.
//!
//! The process of a VM must not wait for the reader of its messages. A pager or a service manager
//! that has stopped reading would otherwise block the thread that serves the API and receives the
//! signals. The message is dropped in this case.

use std::io::{self, ErrorKind, Write};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

/// The time limit for the reader to accept a message.
const TIMEOUT: Duration = Duration::from_millis(500);

/// The number of bytes that a pipe accepts without blocking once it is ready. The value is that of
/// `PIPE_BUF` in Linux.
const PIECE: usize = 4096;

/// How messages are written to standard error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Destination {
    /// Each message is written completely, however long this takes.
    Unlimited,
    /// Standard error may be a pipe, a socket or a terminal, whose reader has a time limit.
    ///
    /// The file stays in blocking mode, which also applies to other processes. It is not opened
    /// again in another mode, because forked processes close all files that they do not know.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(dead_code, reason = "only Linux has processes with a VM")
    )]
    Limited {
        /// Whether the reader has not accepted the last message in time. The next messages do not
        /// wait then, so that they do not add up to a long delay.
        is_stalled: bool,
    },
}

impl Destination {
    /// Returns standard error with a time limit, unless it is a file that accepts all messages.
    #[cfg(target_os = "linux")]
    pub(super) fn limited(standard: &io::StderrLock<'_>) -> Self {
        use rustix::fs::{FileType, fstat};

        let kind = fstat(standard).map(|status| FileType::from_raw_mode(status.st_mode));
        if kind == Ok(FileType::RegularFile) {
            return Self::Unlimited;
        }
        Self::Limited { is_stalled: false }
    }

    /// Writes a message. After an error or the time limit, the rest is dropped.
    pub(super) fn write(&mut self, standard: &mut io::StderrLock<'_>, message: &[u8]) {
        match self {
            // One write for the whole message, because several processes can append to the file.
            Self::Unlimited => {
                let _ = standard.write_all(message);
            }
            Self::Limited { is_stalled } => {
                let timeout = if *is_stalled { Duration::ZERO } else { TIMEOUT };
                let result = write_within(timeout, standard, message);
                *is_stalled = result.is_err_and(|error| error.kind() == ErrorKind::TimedOut);
            }
        }
    }
}

/// Writes a message, unless the reader does not accept it in time.
fn write_within(
    timeout: Duration,
    output: &mut (impl Write + AsFd),
    mut message: &[u8],
) -> io::Result<()> {
    let deadline = Instant::now() + timeout;
    while !message.is_empty() {
        if !has_room(output, deadline)? {
            return Err(ErrorKind::TimedOut.into());
        }
        let piece = message.get(..PIECE).unwrap_or(message);
        match write_at_once(output, piece) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(count) => message = message.get(count..).unwrap_or_default(),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            // Another thread or process has filled the pipe.
            Err(error) if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                return Err(ErrorKind::TimedOut.into());
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Writes a part of a message to a file that has room, without blocking if the kernel supports it.
/// Linux before 6.4 does not for a pipe. The write can then block if another thread or process
/// fills the pipe at the same time.
fn write_at_once(output: &mut (impl Write + AsFd), piece: &[u8]) -> io::Result<usize> {
    #[cfg(target_os = "linux")]
    {
        use rustix::io::{ReadWriteFlags, pwritev2};

        // This is the position for files that have none.
        let position = u64::MAX;
        let pieces = [io::IoSlice::new(piece)];
        match pwritev2(&*output, &pieces, position, ReadWriteFlags::NOWAIT) {
            Err(Errno::OPNOTSUPP | Errno::INVAL | Errno::NOSYS) => {}
            result => return Ok(result?),
        }
    }
    output.write(piece)
}

/// Waits until a file is writable. Returns false at the deadline.
fn has_room(file: &impl AsFd, deadline: Instant) -> io::Result<bool> {
    loop {
        let time_left = deadline.saturating_duration_since(Instant::now());
        let timeout = Timespec::try_from(time_left).unwrap_or_default();
        match poll(&mut [PollFd::new(file, PollFlags::OUT)], Some(&timeout)) {
            Ok(count) => return Ok(count > 0),
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, pipe};
    use std::thread;

    use super::*;

    /// A pipe that accepts nothing until someone reads.
    fn full_pipe() -> (io::PipeReader, io::PipeWriter) {
        let (reader, mut writer) = pipe().unwrap();
        while has_room(&writer, Instant::now()).unwrap() {
            writer.write_all(&[b'x'; PIECE]).unwrap();
        }
        (reader, writer)
    }

    #[test]
    fn a_message_for_a_stalled_reader_is_dropped() {
        let (_reader, mut writer) = full_pipe();
        let started = Instant::now();
        let error = write_within(TIMEOUT, &mut writer, b"lost").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(started.elapsed() >= TIMEOUT);
    }

    #[test]
    fn a_slow_reader_receives_the_whole_message() {
        let (mut reader, mut writer) = full_pipe();
        let message = vec![b'y'; 50 * PIECE];
        let expected = message.len();
        let reading = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            let mut seen = Vec::new();
            reader.read_to_end(&mut seen).unwrap();
            seen.into_iter().filter(|byte| *byte == b'y').count()
        });
        // The reader is slow on a busy host only.
        write_within(Duration::from_secs(20), &mut writer, &message).unwrap();
        drop(writer);
        assert_eq!(reading.join().unwrap(), expected);
    }
}
