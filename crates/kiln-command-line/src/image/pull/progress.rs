//! The progress of a download, as one line on a terminal.

use std::cell::RefCell;
use std::io::{self, IsTerminal, Write};
use std::time::{Duration, Instant};

use kiln_image_store::PullStep;
use kiln_units::ByteSize;

/// The time between two updates.
const INTERVAL: Duration = Duration::from_millis(200);

/// Moves the cursor to the start of the line, and clears the line.
const CLEAR_LINE: &str = "\r\x1b[K";

/// The number of bytes in a MiB.
const MEBIBYTE: u64 = 1 << 20;

/// A line on standard error, which disappears at the end. If standard error is not a terminal,
/// nothing is shown.
#[derive(Debug)]
pub(super) struct Progress {
    /// The name of the image.
    name: String,
    /// The last line and its time.
    last: RefCell<Option<(String, Instant)>>,
    /// Whether standard error is a terminal.
    is_visible: bool,
}

impl Progress {
    /// Returns a progress that shows nothing yet.
    pub(super) fn new(name: String) -> Self {
        Self {
            name,
            last: RefCell::default(),
            is_visible: io::stderr().is_terminal(),
        }
    }

    /// Shows the current step.
    pub(super) fn show(&self, step: PullStep) {
        let mut last = self.last.borrow_mut();
        let is_recent = |(_, time): &(String, Instant)| time.elapsed() < INTERVAL;
        if !self.is_visible || last.as_ref().is_some_and(is_recent) {
            return;
        }
        let line = format!("{}: {}", self.name, description(step));
        if last.as_ref().is_none_or(|(other, _)| *other != line) {
            // The command does not fail because of its progress.
            let _ = write!(io::stderr(), "{CLEAR_LINE}{line}");
        }
        *last = Some((line, Instant::now()));
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if self.last.borrow().is_some() {
            let _ = write!(io::stderr(), "{CLEAR_LINE}");
        }
    }
}

/// Describes a step.
fn description(step: PullStep) -> String {
    match step {
        PullStep::Search => "asking the registry".to_owned(),
        PullStep::Download { received, total } => {
            format!(
                "downloading, {} of {}",
                mebibytes(received),
                mebibytes(total)
            )
        }
        PullStep::Conversion => "converting to a disk".to_owned(),
    }
}

/// Returns a size in MiB with one decimal.
fn mebibytes(size: ByteSize) -> String {
    let tenths = size.as_u64().saturating_mul(10) / MEBIBYTE;
    format!("{}.{} MiB", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_shows_both_sizes() {
        let step = PullStep::Download {
            received: ByteSize::from_bytes(1_600_000),
            total: ByteSize::from_mib(12),
        };
        assert_eq!(description(step), "downloading, 1.5 MiB of 12.0 MiB");
    }
}
