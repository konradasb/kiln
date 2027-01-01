//! The output and the input for snapshot streams.
//!
//! The client chooses the open file, which may be in blocking or non-blocking mode. A blocking
//! write to a pipe without a reader would never return, and the VM could never resume. The output
//! is therefore in non-blocking mode during the write, and Kiln waits with `poll`. The VM is paused
//! during this time, so the wait is limited.

use std::fs::File;
use std::io::{self, Read, Write};
use std::iter;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{Mode, OFlags, fcntl_getfl, open};
use rustix::io::{Errno, ioctl_fionbio};

use crate::system;

/// The interval at which a blocked output checks for a cancellation. The VM has already resumed at
/// that time, so the interval only delays the next request to the thread.
const CHECK_INTERVAL: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 50_000_000,
};

/// The time after which the write fails if the output accepts no data. The reader can be a program
/// that waits for a person, for example for a passphrase.
const STALL_TIMEOUT: Duration = Duration::from_mins(5);

/// An output that fails after the cancellation of the snapshot, or if it accepts no data for
/// [`STALL_TIMEOUT`].
pub(super) struct StreamOutput<'job, F> {
    /// The open file.
    file: &'job File,
    /// Whether the client passed the file in blocking mode.
    was_blocking: bool,
    /// Returns whether the snapshot is still wanted.
    is_wanted: F,
    /// The time after which the write fails if the output accepts no data.
    stall_timeout: Duration,
}

impl<'job, F: Fn() -> bool> StreamOutput<'job, F> {
    /// Puts the file into non-blocking mode. The mode belongs to the open file description, which
    /// other processes may share, so it is restored on drop.
    pub(super) fn new(file: &'job File, is_wanted: F) -> io::Result<Self> {
        let was_blocking = !fcntl_getfl(file)?.contains(OFlags::NONBLOCK);
        if was_blocking {
            ioctl_fionbio(file, true)?;
        }
        Ok(Self {
            file,
            was_blocking,
            is_wanted,
            stall_timeout: STALL_TIMEOUT,
        })
    }

    /// Waits until the file accepts more data.
    fn wait(&self) -> io::Result<()> {
        let begin = Instant::now();
        loop {
            if !(self.is_wanted)() {
                return Err(io::Error::other("the snapshot was cancelled"));
            }
            if begin.elapsed() >= self.stall_timeout {
                let seconds = self.stall_timeout.as_secs();
                let message = format!("the reader has accepted no data for {seconds} s");
                return Err(io::Error::new(io::ErrorKind::TimedOut, message));
            }
            let mut files = [PollFd::new(self.file, PollFlags::OUT)];
            match poll(&mut files, Some(&CHECK_INTERVAL)) {
                Ok(0) | Err(Errno::INTR) => {}
                // The next write reports an error of the file.
                Ok(_) => return Ok(()),
                Err(error) => return Err(error.into()),
            }
        }
    }
}

impl<F: Fn() -> bool> Write for StreamOutput<'_, F> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        loop {
            match self.file.write(data) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => self.wait()?,
                result => return result,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<F> Drop for StreamOutput<'_, F> {
    fn drop(&mut self) {
        if self.was_blocking {
            // This error does not affect the result of the snapshot.
            let _ = ioctl_fionbio(self.file, false);
        }
    }
}

/// An input that waits for data in blocking and non-blocking mode, and fails after the cancellation
/// of the restore.
#[derive(Debug)]
pub(super) struct StreamInput {
    /// The open file.
    pub(super) file: File,
    /// A file that is readable after a cancellation.
    pub(super) cancellation: Option<OwnedFd>,
}

impl StreamInput {
    /// Opens a file for an input. In blocking mode, the open of a FIFO would wait for a writer, and
    /// could not be cancelled. In non-blocking mode, the first read waits instead: the host reports
    /// the end of a FIFO only after a writer has opened and closed it.
    pub(super) fn open_file(path: &Path) -> io::Result<File> {
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        Ok(open(path, flags, Mode::empty())?.into())
    }

    /// Waits until the file has data, has ended or has failed.
    fn wait(&self) -> io::Result<()> {
        let files = iter::once(self.file.as_fd());
        let files: Vec<_> = files
            .chain(self.cancellation.iter().map(AsFd::as_fd))
            .collect();
        let is_ready = system::wait_for_input(&files)?;
        if is_ready.iter().skip(1).any(|is_ready| *is_ready) {
            return Err(io::Error::other("the restore was cancelled"));
        }
        Ok(())
    }
}

impl Read for StreamInput {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        loop {
            // A read of a file in blocking mode could not be cancelled.
            self.wait()?;
            match self.file.read(data) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                result => return result,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::pipe;
    use std::thread;

    use super::*;

    #[test]
    fn a_cancellation_ends_a_blocked_write() {
        let (_reader, writer) = pipe().unwrap();
        let file = File::from(OwnedFd::from(writer));
        let mut output = StreamOutput::new(&file, || false).unwrap();
        // Without a reader, the write fills the pipe and then waits.
        output.write_all(&vec![1; 4 << 20]).unwrap_err();
        assert!(fcntl_getfl(&file).unwrap().contains(OFlags::NONBLOCK));
        drop(output);
        assert!(!fcntl_getfl(&file).unwrap().contains(OFlags::NONBLOCK));
    }

    #[test]
    fn a_reader_that_accepts_nothing_ends_the_write() {
        let (mut reader, writer) = pipe().unwrap();
        let file = File::from(OwnedFd::from(writer));
        // The caller would wait forever without the time limit.
        let begin = Instant::now();
        let is_in_time = || begin.elapsed() < Duration::from_secs(20);
        let mut output = StreamOutput::new(&file, is_in_time).unwrap();
        output.stall_timeout = Duration::from_millis(10);
        let error = output.write_all(&vec![1; 4 << 20]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);

        // The time applies to each wait, and not to the whole stream.
        output.stall_timeout = Duration::from_millis(400);
        let begin = Instant::now();
        thread::scope(|scope| {
            scope.spawn(|| {
                let mut piece = vec![0; 1 << 20];
                for _ in 0..5 {
                    thread::sleep(Duration::from_millis(100));
                    reader.read_exact(&mut piece).unwrap();
                }
            });
            output.write_all(&vec![1; 5 << 20]).unwrap();
        });
        assert!(begin.elapsed() > output.stall_timeout);
    }

    #[test]
    fn a_cancellation_ends_a_blocked_read() {
        let (reader, _silent) = pipe().unwrap();
        let (cancellation, mut canceller) = pipe().unwrap();
        let mut input = StreamInput {
            file: File::from(OwnedFd::from(reader)),
            cancellation: Some(cancellation.into()),
        };
        canceller.write_all(&[1]).unwrap();
        let error = input.read(&mut [0]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
    }

    #[test]
    fn a_fifo_without_a_writer_is_not_at_its_end() {
        use rustix::fs::{CWD, mkfifoat};
        use std::{env, fs, process};

        let path = env::temp_dir().join(format!("kiln-stream-{}", process::id()));
        mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR).unwrap();
        let (cancellation, mut canceller) = pipe().unwrap();
        let mut input = StreamInput {
            file: StreamInput::open_file(&path).unwrap(),
            cancellation: Some(cancellation.into()),
        };
        let mut received = Vec::new();
        thread::scope(|scope| {
            let reader = scope.spawn(|| input.read_to_end(&mut received));
            // A reader that does not wait would have ended by then.
            thread::sleep(Duration::from_millis(50));
            fs::write(&path, "stream").unwrap();
            assert_eq!(reader.join().unwrap().unwrap(), 6);
        });
        assert_eq!(received, b"stream");

        input.file = StreamInput::open_file(&path).unwrap();
        canceller.write_all(&[1]).unwrap();
        input.read(&mut [0]).unwrap_err();
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_non_blocking_pipe_transfers_all_data() {
        let (reader, writer) = pipe().unwrap();
        ioctl_fionbio(&reader, true).unwrap();
        let sent = vec![7; 3 << 20];
        let received = thread::scope(|scope| {
            scope.spawn(|| {
                let file = File::from(OwnedFd::from(writer));
                let mut output = StreamOutput::new(&file, || true).unwrap();
                output.write_all(&sent).unwrap();
            });
            let mut received = Vec::new();
            let mut input = StreamInput {
                file: File::from(OwnedFd::from(reader)),
                cancellation: None,
            };
            input.read_to_end(&mut received).unwrap();
            received
        });
        assert!(received == sent);
    }
}
