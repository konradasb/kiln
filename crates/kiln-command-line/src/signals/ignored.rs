//! The signals that a process ignores, because `nohup` or a shell script has started it.

use std::fs;
use std::sync::OnceLock;

use nix::sys::signal::{SigSet, Signal};

/// Returns the signals that this process ignores. The set is empty if `/proc` is missing.
///
/// Only the first call reads the file, because Kiln never changes the set. A forked child is
/// confined and cannot open files. It inherits both the ignored signals and the result of its
/// parent, which has called this function before its own confinement.
pub(crate) fn ignored_signals() -> SigSet {
    static IGNORED: OnceLock<SigSet> = OnceLock::new();
    *IGNORED
        .get_or_init(|| ignored_in(&fs::read_to_string("/proc/self/status").unwrap_or_default()))
}

/// Returns the ignored signals, given the content of `/proc/self/status`.
fn ignored_in(status: &str) -> SigSet {
    let mut lines = status.lines();
    let mask = lines.find_map(|line| line.strip_prefix("SigIgn:"));
    let mask = mask.and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok());
    // Signal 1 is the lowest bit.
    let bits = mask.unwrap_or_default().to_le_bytes().into_iter();
    let bits = bits.flat_map(|byte| (0..8).map(move |bit| byte >> bit & 1 == 1));
    let signals = (1..).zip(bits).filter(|(_, is_ignored)| *is_ignored);
    signals
        .filter_map(|(number, _)| Signal::try_from(number).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_signals_are_found_in_the_status() {
        // `nohup` in a background job of a script: SIGHUP, SIGINT, SIGQUIT and SIGPIPE.
        let status = "Name:\tkiln\nSigBlk:\t0000000000000002\nSigIgn:\t0000000000001007\n";
        let ignored = ignored_in(status);
        let expected = [
            Signal::SIGHUP,
            Signal::SIGINT,
            Signal::SIGQUIT,
            Signal::SIGPIPE,
        ];
        assert_eq!(ignored, expected.into_iter().collect());
        assert_eq!(ignored_in("Name:\tkiln\n"), SigSet::empty());
    }
}
