//! Cleanup that does not depend on the end of the task.
//!
//! A guard is another process of `xtask`, which runs a hidden subcommand of `cargo xtask host`. It
//! holds the read end of a pipe, and cleans up when the pipe closes. The kernel closes the write
//! end when the task ends for any reason, including Ctrl-C and SIGKILL. The guard also cleans up
//! after a successful task, so every run tests it.

use std::error::Error;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::{env, mem};

/// The process that cleans up after a task.
#[derive(Debug)]
pub(super) struct Guard {
    /// The process.
    process: Child,
    /// The message if the cleanup has failed.
    warning: &'static str,
}

impl Guard {
    /// Starts `cargo xtask host` with these arguments. `warning` is the message if the cleanup
    /// fails. The guard holds `lock` until its end, so the next run waits for the cleanup.
    pub(super) fn start(
        arguments: &[&str],
        warning: &'static str,
        lock: Option<File>,
    ) -> io::Result<Self> {
        let mut command = Command::new(env::current_exe()?);
        command
            .arg("host")
            .args(arguments)
            .stdin(Stdio::piped())
            // The terminal sends the signal of Ctrl-C to the process group of the task.
            .process_group(0);
        if let Some(lock) = lock {
            // The guard prints only to the standard error. As its standard output, it inherits the
            // lock.
            command.stdout(lock);
        }
        let process = command.spawn()?;
        Ok(Self { process, warning })
    }

    /// Starts the cleanup, and waits for its end.
    pub(super) fn finish(mut self) -> Result<(), Box<dyn Error>> {
        if self.clean_up()? {
            Ok(())
        } else {
            Err(self.warning.into())
        }
    }

    /// Closes the pipe, and returns whether the guard has cleaned up.
    fn clean_up(&mut self) -> io::Result<bool> {
        drop(mem::take(&mut self.process.stdin));
        Ok(self.process.wait()?.success())
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // After `finish`, this returns the same status again.
        if !matches!(self.clean_up(), Ok(true)) {
            eprintln!("{}", self.warning);
        }
    }
}

/// Waits in the guard until the task ends.
pub(super) fn wait_for_end_of_task() {
    // An error is also the end of the pipe.
    let _ = io::stdin().read_to_end(&mut Vec::new());
}

/// Prints a message of the guard. The terminal may already be closed, which must not stop the
/// guard.
pub(super) fn report(message: &str) {
    let _ = writeln!(io::stderr(), "{message}");
}
