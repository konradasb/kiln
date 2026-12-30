//! The signals that a process on macOS ignores, because `nohup` or a shell script has started it.
#![expect(unsafe_code, reason = "no safe library returns the action of a signal")]

use std::mem;
use std::ptr;

use nix::libc::{SIG_IGN, sigaction};
use nix::sys::signal::{SigSet, Signal};

/// Returns the signals that this process ignores.
pub(crate) fn ignored_signals() -> SigSet {
    Signal::iterator()
        .filter(|signal| is_ignored(*signal))
        .collect()
}

/// Returns whether this process ignores a signal.
fn is_ignored(signal: Signal) -> bool {
    #[expect(clippy::as_conversions, reason = "the type has no other conversion")]
    let number = signal as i32;
    // SAFETY: a zeroed `sigaction` is valid: it has no handler, no flags and an empty mask.
    let mut action: sigaction = unsafe { mem::zeroed() };
    // SAFETY: a null pointer leaves the action of the signal unchanged. The kernel writes the
    // current one to the local `action`.
    let result = unsafe { sigaction(number, ptr::null(), &raw mut action) };
    result == 0 && action.sa_sigaction == SIG_IGN
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_signals_are_found() {
        // The runtime of Rust ignores SIGPIPE, and nothing in this process ignores SIGTERM.
        let ignored = ignored_signals();
        assert!(ignored.contains(Signal::SIGPIPE));
        assert!(!ignored.contains(Signal::SIGTERM));
    }
}
