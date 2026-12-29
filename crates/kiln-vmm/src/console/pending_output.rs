//! An output buffer for a receiver that may be slow or never read.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, Write};
use std::os::fd::AsFd;
use std::time::Instant;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use super::loss_note;

/// The capacity of the buffer in bytes.
const CAPACITY: usize = 256 << 10;

/// Output that the receiver has not read yet. If the buffer is full, the oldest output is dropped.
#[derive(Debug)]
pub(super) struct PendingOutput {
    /// Bytes to send before the output. They are never dropped.
    first: Vec<u8>,
    /// The output.
    output: VecDeque<u8>,
    /// The number of bytes dropped immediately before the output.
    lost: u64,
}

impl PendingOutput {
    /// Returns a buffer that starts with a greeting, which is never dropped.
    pub(super) fn after(greeting: Vec<u8>) -> Self {
        Self {
            first: greeting,
            output: VecDeque::new(),
            lost: 0,
        }
    }

    /// Adds output, preceded by a note if `lost` bytes were dropped for all receivers. If the
    /// buffer is full, the oldest output is dropped.
    pub(super) fn add(&mut self, lost: u64, bytes: &[u8]) {
        if lost > 0 {
            // The missing bytes follow the output that is already in the buffer.
            self.output.extend(loss_note(lost).as_bytes());
        }
        self.output.extend(bytes);
        let excess = self.output.len().saturating_sub(CAPACITY);
        self.output.drain(..excess);
        let excess = u64::try_from(excess).unwrap_or(u64::MAX);
        self.lost = self.lost.saturating_add(excess);
    }

    /// Returns whether the buffer is empty.
    fn is_empty(&self) -> bool {
        self.first.is_empty() && self.output.is_empty()
    }

    /// Sends as much as possible. The file must be non-blocking.
    pub(super) fn send(&mut self, mut to: impl Write) -> io::Result<()> {
        while !self.is_empty() {
            if self.lost > 0 && self.first.is_empty() {
                self.first = loss_note(self.lost).into_bytes();
                self.lost = 0;
            }
            let is_first = !self.first.is_empty();
            let bytes = if is_first {
                &self.first
            } else {
                self.output.as_slices().0
            };
            match to.write(bytes) {
                Ok(count) if is_first => drop(self.first.drain(..count)),
                Ok(count) => drop(self.output.drain(..count)),
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Sends the remaining output, until the deadline.
    pub(super) fn finish<File: AsFd>(&mut self, to: &File, deadline: Instant)
    where
        for<'file> &'file File: Write,
    {
        while !self.is_empty() && has_room(to, deadline) {
            if self.send(to).is_err() {
                break;
            }
        }
    }
}

/// Waits until a file is writable. Returns false at the deadline.
fn has_room(file: &impl AsFd, deadline: Instant) -> bool {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let timeout = Timespec::try_from(remaining).unwrap_or_default();
        match poll(&mut [PollFd::new(file, PollFlags::OUT)], Some(&timeout)) {
            Ok(count) => return count > 0,
            Err(Errno::INTR) => {}
            Err(_) => return false,
        }
    }
}
