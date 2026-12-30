//! Reads from programs, terminals and guests with a time limit, so that a test fails instead of
//! hanging when nothing sends the expected data.

use std::io::{self, ErrorKind, Read};
use std::os::fd::AsFd;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::programs::LIMIT;

/// A reader that fails with [`ErrorKind::TimedOut`] if neither data nor the end arrives within
/// 180 s, the time limit for a program.
///
/// It never reads ahead, so a pipe or a terminal fills up as with the original reader.
#[derive(Debug)]
pub struct LimitedReader<R> {
    /// The original reader.
    reader: R,
    /// The time limit for each read. Only the tests of this module change it.
    limit: Duration,
}

impl<R: AsFd + Read> LimitedReader<R> {
    /// Limits the time of each read from a pipe, a terminal or a socket.
    pub const fn new(reader: R) -> Self {
        Self {
            reader,
            limit: LIMIT,
        }
    }
}

impl<R: AsFd + Read> Read for LimitedReader<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let limit = Timespec::try_from(self.limit).map_err(io::Error::other)?;
        let mut files = [PollFd::new(&self.reader, PollFlags::IN)];
        // The callers of `read` repeat an interrupted call.
        if poll(&mut files, Some(&limit))? == 0 {
            return Err(io::Error::new(ErrorKind::TimedOut, "no data in time"));
        }
        self.reader.read(bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Write, pipe};

    use super::*;

    #[test]
    fn data_and_its_end_are_read() {
        let (reader, mut writer) = pipe().unwrap();
        writer.write_all(b"data").unwrap();
        drop(writer);
        let mut text = String::new();
        LimitedReader::new(reader)
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "data");
    }

    #[test]
    fn a_silent_writer_ends_the_read() {
        let (reader, _writer) = pipe().unwrap();
        let limit = Duration::from_millis(20);
        let error = LimitedReader { reader, limit }.read(&mut [0]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }
}
