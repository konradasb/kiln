//! The output of a snapshot or a crash dump that the client copies from another host.
//!
//! The caller of the client opens the output, and other processes can share its open file, so the
//! client does not change its mode. In blocking mode, a write to a pipe whose reader has stalled
//! would block despite the limits of the client. Such a write therefore waits until the output is
//! ready, and is no longer than what a ready output always accepts.

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::FileTypeExt;

use rustix::event::PollFlags;
use rustix::fs::{OFlags, fcntl_getfl};
use rustix::pipe::PIPE_BUF;

use crate::Error;
use crate::timed_stream::{Limits, TimedStream};

/// An open file of the caller, to which writes end with the limits of the request.
#[derive(Debug)]
pub(super) struct OutputStream {
    /// The file.
    stream: TimedStream<File>,
    /// Whether a write that is too long can block.
    can_block: bool,
}

impl OutputStream {
    /// Returns the output to this file.
    ///
    /// # Errors
    ///
    /// Fails if this process has too many open files.
    pub(super) fn new(output: impl AsFd, limits: Limits) -> Result<Self, Error> {
        Self::with_limits(output, limits).map_err(Error::SnapshotOutput)
    }

    /// Returns the output to this file.
    fn with_limits(output: impl AsFd, limits: Limits) -> io::Result<Self> {
        let file = File::from(output.as_fd().try_clone_to_owned()?);
        let kind = file.metadata()?.file_type();
        let is_stream = kind.is_fifo() || kind.is_socket() || kind.is_char_device();
        let is_blocking = !fcntl_getfl(&file)?.contains(OFlags::NONBLOCK);
        Ok(Self {
            can_block: is_stream && is_blocking && !limits.is_unlimited(),
            stream: TimedStream::new(file, limits),
        })
    }
}

impl Write for OutputStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !self.can_block {
            return self.stream.write(bytes);
        }
        self.stream.wait(PollFlags::OUT)?;
        self.stream.write(bytes.get(..PIPE_BUF).unwrap_or(bytes))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::io::{ErrorKind, PipeWriter, Read};
    use std::sync::Arc;
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::{Duration, Instant};

    use rustix::io::ioctl_fionbio;

    use super::*;
    use crate::timed_stream::is_cancellation;

    /// Passes a full pipe in blocking mode to `write`. Nobody reads the pipe, and its reader ends
    /// after ten seconds, so that a write without limits fails too.
    pub(in crate::client) fn with_stalled_reader<T>(write: impl FnOnce(&PipeWriter) -> T) -> T {
        let (reader, mut writer) = io::pipe().unwrap();
        ioctl_fionbio(&writer, true).unwrap();
        while writer.write(&[0; PIPE_BUF]).is_ok() {}
        ioctl_fionbio(&writer, false).unwrap();
        let (end, ended) = channel::<()>();
        thread::scope(|scope| {
            scope.spawn(move || {
                let _ = ended.recv_timeout(Duration::from_secs(10));
                drop(reader);
            });
            let result = write(&writer);
            drop(end);
            result
        })
    }

    /// Returns the error of a write with these limits to an output that accepts nothing.
    fn error_of_stalled_output(limits: Limits) -> io::Error {
        with_stalled_reader(|writer| {
            let mut output = OutputStream::new(writer, limits).unwrap();
            output.write_all(b"data").unwrap_err()
        })
    }

    #[test]
    fn a_stalled_reader_does_not_block_a_request_with_limits() {
        let deadline = Instant::now() + Duration::from_millis(20);
        let error = error_of_stalled_output(Limits::until(Some(deadline)));
        assert_eq!(error.kind(), ErrorKind::TimedOut);

        let (cancellation, trigger) = io::pipe().unwrap();
        drop(trigger);
        let error = error_of_stalled_output(Limits {
            deadline: None,
            cancellation: Some(Arc::new(cancellation.into())),
        });
        assert!(is_cancellation(&error), "{error}");
    }

    #[test]
    fn a_slow_reader_receives_everything() {
        let (mut reader, writer) = io::pipe().unwrap();
        let sent: Vec<u8> = (0..=u8::MAX).cycle().take(1 << 20).collect();
        let received = thread::spawn(move || {
            let mut received = Vec::new();
            reader.read_to_end(&mut received).unwrap();
            received
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut output = OutputStream::new(&writer, Limits::until(Some(deadline))).unwrap();
        output.write_all(&sent).unwrap();
        drop((output, writer));
        assert!(received.join().unwrap() == sent);
    }
}
