//! The output that a file could not store, because its file system was full.
//!
//! A full file system is often temporary. The console therefore continues with the next output as
//! soon as there is space, instead of dropping all later output.

use std::io::{self, ErrorKind};

/// The output that a file could not store since the last successful write.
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
    /// output, and the output. A full file system is not an error: the output is dropped, and
    /// counts as dropped before the next output.
    pub(super) fn write_next(
        &mut self,
        lost: u64,
        bytes: &[u8],
        write: impl FnOnce(u64, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let lost = self.size.saturating_add(lost);
        if lost == 0 && bytes.is_empty() {
            return Ok(());
        }
        match write(lost, bytes) {
            Err(error) if is_full(&error) => {
                let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                self.size = lost.saturating_add(size);
                if !self.is_reported {
                    log::warn!(
                        "console output is dropped until its file system has space: {error}"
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_continues_when_the_file_system_has_space_again() {
        let mut unwritten = UnwrittenOutput::default();
        for (lost, kind) in [(1, ErrorKind::StorageFull), (0, ErrorKind::QuotaExceeded)] {
            let full = |_: u64, _: &[u8]| Err(kind.into());
            unwritten.write_next(lost, b"four", full).unwrap();
        }
        let mut written = Vec::new();
        for _ in 0..2 {
            let write = |lost, bytes: &[u8]| {
                written.push((lost, bytes.to_vec()));
                Ok(())
            };
            unwritten.write_next(0, b"next", write).unwrap();
        }
        assert_eq!(written, [(9, b"next".to_vec()), (0, b"next".to_vec())]);
    }

    #[test]
    fn other_errors_are_reported() {
        let closed = |_: u64, _: &[u8]| Err(ErrorKind::BrokenPipe.into());
        let result = UnwrittenOutput::default().write_next(0, b"text", closed);
        assert_eq!(result.unwrap_err().kind(), ErrorKind::BrokenPipe);
    }
}
