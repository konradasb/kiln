//! The output that a file did not accept for some time, for example because its file system was
//! full.
//!
//! The console continues with the next output as soon as the file accepts it, instead of dropping
//! all later output.

use std::io::{self, ErrorKind};

/// The output that a file did not accept since the last successful write.
#[derive(Debug, Default)]
pub(super) struct UnwrittenOutput {
    /// The size, in bytes. It includes output whose beginning is in the file.
    size: u64,
    /// Whether the log of Kiln contains a warning. The guest determines the number of failures, so
    /// only the first one is reported.
    is_reported: bool,
}

impl UnwrittenOutput {
    /// Writes output with a function, whose arguments are the number of bytes dropped before the
    /// output, and the output. The function sets the number to 0 once the file contains it. A
    /// temporary error drops the output, which then counts as dropped before the next output.
    pub(super) fn write_next(
        &mut self,
        lost: u64,
        bytes: &[u8],
        write: impl FnOnce(&mut u64, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut lost = self.size.saturating_add(lost);
        if lost == 0 && bytes.is_empty() {
            return Ok(());
        }
        match write(&mut lost, bytes) {
            Err(error) if is_temporary(&error) => {
                let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                self.size = lost.saturating_add(size);
                if !self.is_reported {
                    log::warn!(
                        "console output is dropped until its file accepts it again: {error}"
                    );
                    self.is_reported = true;
                }
                Ok(())
            }
            result => {
                self.size = 0;
                result
            }
        }
    }
}

/// Returns whether an operation failed because the file system or the quota of the user is full.
pub(super) fn is_full(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded
    )
}

/// Returns whether a later write to the same file can succeed. A process that shares a pipe can set
/// it to non-blocking mode.
fn is_temporary(error: &io::Error) -> bool {
    is_full(error) || error.kind() == ErrorKind::WouldBlock
}

#[cfg(test)]
mod tests {
    use std::mem;

    use super::*;

    #[test]
    fn output_continues_after_a_temporary_error() {
        let mut unwritten = UnwrittenOutput::default();
        for (lost, kind) in [
            (1, ErrorKind::StorageFull),
            (0, ErrorKind::QuotaExceeded),
            (0, ErrorKind::WouldBlock),
        ] {
            let full = |_: &mut u64, _: &[u8]| Err(kind.into());
            unwritten.write_next(lost, b"four", full).unwrap();
        }
        let mut written = Vec::new();
        for _ in 0..2 {
            let write = |lost: &mut u64, bytes: &[u8]| {
                written.push((*lost, bytes.to_vec()));
                Ok(())
            };
            unwritten.write_next(0, b"next", write).unwrap();
        }
        assert_eq!(written, [(13, b"next".to_vec()), (0, b"next".to_vec())]);
    }

    #[test]
    fn dropped_output_is_reported_once() {
        let mut unwritten = UnwrittenOutput::default();
        let only_the_number = |lost: &mut u64, _: &[u8]| {
            assert_eq!(mem::take(lost), 9);
            Err(ErrorKind::WouldBlock.into())
        };
        unwritten.write_next(9, b"four", only_the_number).unwrap();
        let write = |lost: &mut u64, _: &[u8]| {
            assert_eq!(*lost, 4);
            Ok(())
        };
        unwritten.write_next(0, b"next", write).unwrap();
    }

    #[test]
    fn other_errors_are_reported() {
        let closed = |_: &mut u64, _: &[u8]| Err(ErrorKind::BrokenPipe.into());
        let result = UnwrittenOutput::default().write_next(0, b"text", closed);
        assert_eq!(result.unwrap_err().kind(), ErrorKind::BrokenPipe);
    }
}
