//! Processes of `ssh`, and their end.
//!
//! A process of `ssh` does not notice that nobody reads its output any more, as long as there is
//! none. Therefore every process that this crate starts is ended explicitly: after its use, after a
//! time limit, or by [`end_connections`].

use std::collections::BTreeSet;
use std::io;
use std::process::{Child, Command, ExitStatus};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};

/// The time for `ssh` to restore the terminal and to exit after a signal.
const EXIT_TIME: Duration = Duration::from_millis(500);

/// The longest interval between two checks whether a process has ended.
const MAX_INTERVAL: Duration = Duration::from_millis(10);

/// The processes that have not been waited for, so that their IDs are still valid.
static PROCESSES: Mutex<BTreeSet<ProcessId>> = Mutex::new(BTreeSet::new());

/// The ID of a process.
type ProcessId = i32;

/// A process of `ssh`, which is ended on drop.
#[derive(Debug)]
pub(crate) struct SshProcess {
    /// The process.
    process: Child,
    /// Its status after its end.
    status: Option<ExitStatus>,
}

/// Ends the `ssh` processes of all connections that this process has opened. A program calls this
/// before it exits, because the threads that would end them end with the program. The connections
/// that `ssh` keeps for later commands remain open until their time limit.
pub fn end_connections() {
    for id in &*processes() {
        end(*id, Signal::TERM);
    }
}

/// Returns the set of processes.
fn processes() -> MutexGuard<'static, BTreeSet<ProcessId>> {
    PROCESSES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends a signal to a process that nobody has waited for.
fn end(id: ProcessId, signal: Signal) {
    if let Some(id) = Pid::from_raw(id) {
        // This fails only if the process has already ended.
        let _ = kill_process(id, signal);
    }
}

impl SshProcess {
    /// Starts a command.
    pub(crate) fn start(command: &mut Command) -> io::Result<Self> {
        // The lock is held, so that the end of all processes includes this one.
        let mut processes = processes();
        let process = command.spawn()?;
        processes.insert(process.id().cast_signed());
        Ok(Self {
            process,
            status: None,
        })
    }

    /// Returns the process, for its standard files.
    pub(crate) fn files(&mut self) -> &mut Child {
        &mut self.process
    }

    /// Returns the status if the process has ended.
    pub(crate) fn status(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.status.is_none() {
            // The ID can belong to another process as soon as the status has been read.
            let mut processes = processes();
            self.status = self.process.try_wait()?;
            if self.status.is_some() {
                processes.remove(&self.process.id().cast_signed());
            }
        }
        Ok(self.status)
    }

    /// Waits until the process has ended, at most until the deadline.
    pub(crate) fn wait_until(
        &mut self,
        deadline: Option<Instant>,
    ) -> io::Result<Option<ExitStatus>> {
        let mut interval = Duration::from_micros(100);
        loop {
            if let Some(status) = self.status()? {
                return Ok(Some(status));
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Ok(None);
            }
            thread::sleep(interval);
            interval = interval.saturating_mul(2).min(MAX_INTERVAL);
        }
    }
}

impl Drop for SshProcess {
    fn drop(&mut self) {
        for signal in [Signal::TERM, Signal::KILL] {
            if !matches!(self.status(), Ok(None)) {
                return;
            }
            end(self.process.id().cast_signed(), signal);
            let deadline = Instant::now().checked_add(EXIT_TIME);
            // An error leaves nothing to wait for.
            let _ = self.wait_until(deadline);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns whether a process exists.
    fn exists(id: ProcessId) -> bool {
        rustix::process::test_kill_process(Pid::from_raw(id).unwrap()).is_ok()
    }

    #[test]
    fn a_process_ends_with_its_value() {
        let process = SshProcess::start(Command::new("sleep").arg("100")).unwrap();
        let id = process.process.id().cast_signed();
        assert!(exists(id) && processes().contains(&id));
        drop(process);
        assert!(!exists(id) && !processes().contains(&id));
    }

    #[test]
    fn a_process_that_ignores_the_signal_is_killed() {
        let script = "trap '' TERM; echo; while :; do sleep 0.01; done";
        let mut command = Command::new("sh");
        command
            .args(["-c", script])
            .stdout(std::process::Stdio::piped());
        let mut process = SshProcess::start(&mut command).unwrap();
        let mut output = process.files().stdout.take().unwrap();
        io::Read::read_exact(&mut output, &mut [0]).unwrap();
        let id = process.process.id().cast_signed();
        drop(process);
        assert!(!exists(id));
    }

    #[test]
    fn a_wait_has_a_limit() {
        let mut process = SshProcess::start(Command::new("sleep").arg("100")).unwrap();
        let deadline = Instant::now() + Duration::from_millis(5);
        assert_eq!(process.wait_until(Some(deadline)).unwrap(), None);
        let mut process = SshProcess::start(&mut Command::new("true")).unwrap();
        assert!(process.wait_until(None).unwrap().unwrap().success());
    }
}
