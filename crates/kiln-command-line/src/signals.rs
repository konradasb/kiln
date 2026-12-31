//! Signals as files, so that a thread can wait for them together with other files.

#[cfg(target_os = "macos")]
mod actions;
#[cfg(target_os = "linux")]
mod ignored;
#[cfg(target_os = "macos")]
mod kernel_queue;
#[cfg(target_os = "linux")]
mod signal_descriptor;

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::Duration;

use nix::sys::signal::{SigSet, Signal};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use crate::failure::{Failure, host_failure};
#[cfg(target_os = "macos")]
use actions::ignored_signals;
#[cfg(target_os = "linux")]
use ignored::ignored_signals;
#[cfg(target_os = "macos")]
pub(crate) use kernel_queue::SignalFile;
#[cfg(target_os = "linux")]
pub(crate) use signal_descriptor::SignalFile;

/// The maximum timeout of one wait. macOS refuses timeouts of more than 24 days.
const MAX_TIMEOUT: Duration = Duration::from_hours(24);

/// The files that are ready after [`SignalFile::wait_with`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Ready {
    /// Whether a signal has arrived.
    pub(crate) signals: bool,
    /// Whether the input has data or has ended.
    pub(crate) input: bool,
}

/// Waits with `poll` until a signal has arrived, or an input has data or has ended.
fn poll_with(signals: &SignalFile, input: BorrowedFd<'_>) -> io::Result<Ready> {
    let mut files = [
        PollFd::new(signals, PollFlags::IN),
        PollFd::from_borrowed_fd(input, PollFlags::IN),
    ];
    wait(&mut files, None).map_err(|failure| io::Error::other(failure.detail))?;
    let [signals, input] = files.map(|file| !file.revents().is_empty());
    Ok(Ready { signals, input })
}

/// Waits until a file is ready, at most for `timeout`. Returns false after the timeout, or after
/// [`MAX_TIMEOUT`] if that is shorter. A signal can end the wait early.
pub(crate) fn wait(files: &mut [PollFd<'_>], timeout: Option<Duration>) -> Result<bool, Failure> {
    let timeout = timeout.and_then(|timeout| Timespec::try_from(timeout.min(MAX_TIMEOUT)).ok());
    match poll(files, timeout.as_ref()) {
        Ok(count) => Ok(count > 0),
        Err(Errno::INTR) => Ok(true),
        Err(error) => Err(host_failure("to wait", &error.into())),
    }
}

/// Returns the signals that this process does not ignore. A file for signals also reports ignored
/// ones, but `nohup kiln run` must continue after the end of its terminal.
pub(crate) fn without_ignored(signals: &[Signal]) -> SigSet {
    let ignored = ignored_signals();
    let signals = signals.iter().copied();
    signals
        .filter(|signal| !ignored.contains(*signal))
        .collect()
}

/// Returns the number of a signal.
pub(crate) fn number_of(signal: Signal) -> u8 {
    #[expect(clippy::as_conversions, reason = "the type has no other conversion")]
    let number = signal as i32;
    // All signals of this type have numbers below 32.
    u8::try_from(number).unwrap_or_default()
}

/// Receives the signals that request the end of this process, so that it can stop the VM and
/// restore the terminal.
#[derive(Debug)]
pub(crate) struct EndSignals(SignalFile);

impl EndSignals {
    /// Blocks the signals for this thread and all threads that it starts later. Signals that the
    /// process ignores remain ignored.
    ///
    /// This also blocks SIGXFSZ, so a file at its size limit does not end the process. A guest
    /// could otherwise end it with its output. The failed write is sufficient.
    pub(crate) fn block() -> io::Result<Self> {
        let signals = without_ignored(&[
            Signal::SIGINT,
            Signal::SIGTERM,
            Signal::SIGHUP,
            Signal::SIGQUIT,
        ]);
        signals.thread_block()?;
        SigSet::from(Signal::SIGXFSZ).thread_block()?;
        Ok(Self(SignalFile::open(&signals)?))
    }

    /// Returns the next signal, if one has arrived.
    pub(crate) fn next(&self) -> Option<Signal> {
        self.0.next()
    }

    /// Returns another file that is readable when a signal has arrived.
    pub(crate) fn file(&self) -> io::Result<OwnedFd> {
        self.0.as_fd().try_clone_to_owned()
    }
}

/// The file is readable when a signal has arrived.
impl AsFd for EndSignals {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Receives a SIGTERM that requests the cancellation of an operation.
#[derive(Debug)]
pub(crate) struct CancelSignal(SigSet);

impl CancelSignal {
    /// Blocks the signal for this thread and all threads that it starts later.
    pub(crate) fn block() -> io::Result<Self> {
        let signal = SigSet::from(Signal::SIGTERM);
        signal.thread_block()?;
        Ok(Self(signal))
    }

    /// Waits for the signal. The next one ends this process, as long as this thread exists.
    pub(crate) fn wait(self) -> io::Result<()> {
        // Unlike a file, this also removes the pending signal on macOS.
        self.0.wait()?;
        Ok(self.0.thread_unblock()?)
    }
}

/// Receives the signals for a new size of the terminal.
#[derive(Debug)]
pub(crate) struct SizeChanges(SignalFile);

impl SizeChanges {
    /// Blocks the signal for this thread and all threads that it starts later.
    pub(crate) fn block() -> io::Result<Self> {
        let signals = SigSet::from(Signal::SIGWINCH);
        signals.thread_block()?;
        Ok(Self(SignalFile::open(&signals)?))
    }

    /// Returns whether the size has changed since the last call.
    pub(crate) fn have_come(&self) -> bool {
        self.0.next().is_some()
    }
}

/// The file is readable when a signal has arrived.
impl AsFd for SizeChanges {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;
    #[cfg(target_os = "linux")]
    use nix::sys::pthread::{pthread_kill, pthread_self};

    /// Returns whether the file is readable.
    fn is_ready(file: &SignalFile) -> bool {
        let mut files = [PollFd::new(file, PollFlags::IN)];
        wait(&mut files, Some(Duration::ZERO)).unwrap()
    }

    #[test]
    fn a_timeout_can_be_longer_than_the_system_permits() {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(writer);
        let mut files = [PollFd::new(&reader, PollFlags::IN)];
        for timeout in [Duration::from_hours(24 * 365), Duration::MAX] {
            assert!(wait(&mut files, Some(timeout)).unwrap());
        }
    }

    /// Sends a signal that other threads ignore.
    fn send_new_size() {
        // Linux discards an ignored signal unless it is for a thread that blocks it, and macOS
        // reports only signals for the process.
        #[cfg(target_os = "linux")]
        pthread_kill(pthread_self(), Signal::SIGWINCH).unwrap();
        #[cfg(target_os = "macos")]
        nix::sys::signal::kill(nix::unistd::getpid(), Signal::SIGWINCH).unwrap();
    }

    #[test]
    fn a_blocked_signal_makes_the_file_readable() {
        // The mask of blocked signals applies only to this thread.
        let received = thread::spawn(|| {
            let signals: SigSet = [Signal::SIGTERM, Signal::SIGWINCH].into_iter().collect();
            signals.thread_block().unwrap();
            let file = SignalFile::open(&signals).unwrap();
            assert!(!is_ready(&file));
            assert_eq!(file.next(), None);
            send_new_size();
            assert!(is_ready(&file));
            let first = file.next();
            assert!(!is_ready(&file));
            (first, file.next())
        });
        assert_eq!(received.join().unwrap(), (Some(Signal::SIGWINCH), None));
    }
}
