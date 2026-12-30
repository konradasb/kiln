//! Signals that end a command only after it has removed its incomplete files.
//!
//! Ctrl-C normally ends a process at once, and an incomplete snapshot would remain. A command that
//! writes one therefore blocks the signals and observes them with a file, on which it cancels its
//! work. The signal remains pending. It ends the process as soon as it is no longer blocked, so
//! the shell sees the usual exit status.
//!
//! The removal of a VM is not cancelled, because its process ends first. It only blocks the signals
//! until the directory of the VM is removed too. A command that removes several VMs in several
//! threads blocks the signals before it starts the threads.

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, OwnedFd};

use nix::sys::signal::{SigSet, SigmaskHow, Signal};
use rustix::event::{PollFd, PollFlags};

use crate::failure::{Failure, host_failure};
use crate::signals::{SignalFile, wait, without_ignored};

/// The signals that request the end of a process.
const END_SIGNALS: [Signal; 3] = [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP];

/// Defers the signals until drop. If one has arrived by then, it ends the process, unless the
/// signals were already blocked before.
#[derive(Debug)]
pub(crate) struct DeferredSignals {
    /// The signals that this thread blocked before.
    previous: SigSet,
    /// A file that is readable once a signal has arrived.
    file: SignalFile,
}

impl DeferredSignals {
    /// Blocks the signals for this thread and all threads that it starts later.
    pub(crate) fn block() -> Result<Self, Failure> {
        let block = || {
            let signals = without_ignored(&END_SIGNALS);
            let file = SignalFile::open(&signals)?;
            let previous = signals.thread_swap_mask(SigmaskHow::SIG_BLOCK)?;
            Ok(Self { previous, file })
        };
        block().map_err(|error: io::Error| host_failure("to receive signals", &error))
    }

    /// Returns whether no signal has arrived yet.
    pub(crate) fn are_absent(&self) -> bool {
        let mut files = [PollFd::new(&self.file, PollFlags::IN)];
        // A failure is not a signal.
        !wait(&mut files, Some(std::time::Duration::ZERO)).unwrap_or(false)
    }

    /// Returns a file that is readable once a signal has arrived.
    pub(crate) fn file(&self) -> Result<OwnedFd, Failure> {
        let file = self.file.as_fd().try_clone_to_owned();
        file.map_err(|error| host_failure("to receive signals", &error))
    }
}

impl Drop for DeferredSignals {
    fn drop(&mut self) {
        // This fails only for an invalid argument. A pending signal ends the process here.
        let _ = self.previous.thread_set_mask();
    }
}

/// An input that fails once a deferred signal has arrived.
#[derive(Debug)]
pub(crate) struct InterruptibleInput<'signals> {
    /// The input.
    pub(crate) file: File,
    /// The signals.
    pub(crate) signals: &'signals DeferredSignals,
}

impl Read for InterruptibleInput<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let ready = self.signals.file.wait_with(&self.file)?;
            if ready.signals {
                return Err(io::Error::other("a signal has ended the command"));
            }
            if ready.input {
                return self.file.read(buffer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{env, fs, process, thread};

    use rustix::fs::{CWD, Mode, mkfifoat};

    use super::*;

    #[test]
    fn an_input_can_be_a_fifo() {
        let path = env::temp_dir().join(format!("kiln-input-{}", process::id()));
        mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR).unwrap();
        // The signals are blocked only in this thread.
        let received = thread::scope(|scope| {
            scope.spawn(|| fs::write(&path, "stream").unwrap());
            let reader = scope.spawn(|| {
                let file = File::open(&path)?;
                let signals = &DeferredSignals::block().unwrap();
                let mut received = String::new();
                InterruptibleInput { file, signals }.read_to_string(&mut received)?;
                io::Result::Ok(received)
            });
            reader.join().unwrap()
        });
        fs::remove_file(&path).unwrap();
        assert_eq!(received.unwrap(), "stream");
    }
}
