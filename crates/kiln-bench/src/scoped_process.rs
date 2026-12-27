//! Processes that are killed with the value that owns them, even if a run fails.

use std::io;
use std::process::{Child, ChildStdout, Command};

/// A process that is killed on drop.
#[derive(Debug)]
pub(crate) struct ScopedProcess {
    /// The process.
    child: Child,
}

impl ScopedProcess {
    /// Starts a command.
    pub(crate) fn start(command: &mut Command) -> io::Result<Self> {
        command.spawn().map(|child| Self { child })
    }

    /// Returns the process ID.
    pub(crate) fn id(&self) -> u32 {
        self.child.id()
    }

    /// Takes the standard output, if it is a pipe and has not been taken yet.
    pub(crate) fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }
}

impl Drop for ScopedProcess {
    fn drop(&mut self) {
        // Both calls fail only if the process has already been reaped.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
