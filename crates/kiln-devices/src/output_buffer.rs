//! The buffer for console output between a vCPU and the console thread.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// A buffer for the output of a guest. Another thread takes the output, so a slow terminal or pipe
/// never blocks a vCPU.
///
/// The capacity is limited. If the guest writes faster than the output is read, the oldest output
/// is dropped, because the last lines before a crash are the most important ones.
#[derive(Debug)]
pub struct OutputBuffer {
    /// The buffered output.
    contents: Mutex<Contents>,
    /// The capacity in bytes.
    capacity: usize,
}

/// The state of an [`OutputBuffer`].
#[derive(Debug, Default)]
struct Contents {
    /// The bytes, oldest first.
    bytes: VecDeque<u8>,
    /// The number of bytes dropped since the last call of `take`.
    lost: u64,
}

/// Output taken from an [`OutputBuffer`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TakenOutput {
    /// The number of bytes dropped immediately before this output.
    pub lost: u64,
    /// The bytes.
    pub bytes: Vec<u8>,
}

impl OutputBuffer {
    /// Returns an empty buffer with this capacity in bytes.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            contents: Mutex::default(),
            capacity,
        }
    }

    /// Removes and returns all output.
    #[must_use]
    pub fn take(&self) -> TakenOutput {
        let Contents { bytes, lost } = std::mem::take(&mut *self.contents());
        TakenOutput {
            lost,
            bytes: bytes.into(),
        }
    }

    /// Returns the state. It remains valid after a panic of another thread.
    fn contents(&self) -> MutexGuard<'_, Contents> {
        self.contents.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a byte. Returns whether the buffer was empty before, in which case the caller must wake
    /// the console thread.
    pub fn push(&self, byte: u8) -> bool {
        let mut contents = self.contents();
        let was_empty = contents.bytes.is_empty();
        while contents.bytes.len() >= self.capacity.max(1) {
            contents.bytes.pop_front();
            contents.lost = contents.lost.saturating_add(1);
        }
        contents.bytes.push_back(byte);
        was_empty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_output_is_dropped_first() {
        let buffer = OutputBuffer::new(4);
        let wakes = b"abcdef".map(|byte| buffer.push(byte));
        assert_eq!(wakes, [true, false, false, false, false, false]);
        let taken = buffer.take();
        assert_eq!((taken.lost, &taken.bytes[..]), (2, &b"cdef"[..]));
        assert!(buffer.push(b'g'));
        let taken = buffer.take();
        assert_eq!((taken.lost, &taken.bytes[..]), (0, &b"g"[..]));
        assert_eq!(buffer.take(), TakenOutput::default());
    }
}
