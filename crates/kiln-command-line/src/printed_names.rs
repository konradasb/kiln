//! The names that a command prints while it changes several VMs or devices.

use std::io::{self, Write};

/// The output of such a command. A failure to print a name does not end the command, which would
/// otherwise leave the remaining changes undone, or lose the failures of others.
pub(crate) struct PrintedNames<'output> {
    /// The output.
    output: &'output mut dyn Write,
    /// The first failure.
    result: io::Result<()>,
}

impl<'output> PrintedNames<'output> {
    /// Prints to `output`.
    pub(crate) fn new(output: &'output mut dyn Write) -> Self {
        Self {
            output,
            result: Ok(()),
        }
    }

    /// Prints a name on a line of its own, unless a previous one has failed.
    pub(crate) fn print(&mut self, name: &str) {
        if self.result.is_ok() {
            self.result = writeln!(self.output, "{name}");
        }
    }

    /// Returns the first failure to print a name.
    pub(crate) fn finish(self) -> io::Result<()> {
        self.result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pipe without a reader.
    struct ClosedPipe;

    impl Write for ClosedPipe {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_first_failure_is_kept_until_the_end() {
        let mut output = Vec::new();
        let mut names = PrintedNames::new(&mut output);
        names.print("a");
        names.print("b");
        names.finish().unwrap();
        assert_eq!(output, b"a\nb\n");

        let mut output = ClosedPipe;
        let mut names = PrintedNames::new(&mut output);
        names.print("a");
        names.print("b");
        let error = names.finish().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }
}
