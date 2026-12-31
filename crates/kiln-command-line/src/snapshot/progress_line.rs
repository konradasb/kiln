//! The progress of a snapshot in a line on the terminal.

use std::io::{self, IsTerminal, PipeWriter, Write, pipe};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use kiln_api::Change;
use kiln_sdk::Events;
use kiln_thread::thread;
use kiln_units::ByteSize;

use crate::events::percentage;
use crate::vm_client::VmClient;

/// The time before the line appears. Most snapshots are complete by then. The past events of the
/// VM, which can include those of earlier snapshots, have also been received by then.
const DELAY: Duration = Duration::from_secs(1);

/// Shows the progress of a snapshot on standard error until drop, and then removes the line.
#[derive(Debug)]
pub(crate) struct ProgressLine {
    /// Ends the event stream when it is closed.
    end: Option<PipeWriter>,
    /// The thread that receives the events.
    thread: Option<JoinHandle<()>>,
}

impl ProgressLine {
    /// Starts to show the progress of the next snapshot of a VM, if standard error is a terminal.
    /// The snapshot does not depend on it, so an error only prevents the line.
    pub(crate) fn show(client: &VmClient) -> Option<Self> {
        if !io::stderr().is_terminal() {
            return None;
        }
        Self::start(client, io::stderr())
    }

    /// Starts to write the progress to `output`. The thread also requests the events, because a
    /// remote VM can answer slowly, and signals do not cancel this request.
    fn start(client: &VmClient, mut output: impl Write + Send + 'static) -> Option<Self> {
        let (cancellation, end) = pipe().ok()?;
        let client = client.cancelled_by(cancellation.into());
        let show = move || {
            if let Ok(events) = client.events(None) {
                show_until_end(events, Instant::now(), &mut output);
            }
        };
        Some(Self {
            end: Some(end),
            thread: Some(thread("progress").spawn(show).ok()?),
        })
    }
}

impl Drop for ProgressLine {
    fn drop(&mut self) {
        self.end = None;
        if let Some(thread) = self.thread.take() {
            // The thread does not panic.
            let _ = thread.join();
        }
    }
}

/// Writes a line for each progress event over the previous line. Removes the last line when there
/// are no more events.
fn show_until_end(events: Events, started: Instant, output: &mut impl Write) {
    let mut width = 0;
    let mut write = |line: &str| {
        // Spaces cover the rest of a longer previous line.
        let _ = write!(output, "\r{line:width$}\r").and_then(|()| output.flush());
        width = line.len();
    };
    for event in events.map_while(Result::ok) {
        if let Change::SnapshotProgress { written, size, .. } = event.change
            && started.elapsed() >= DELAY
        {
            write(&line(written, size));
        }
    }
    write("");
}

/// Returns the line for a progress event.
fn line(written: ByteSize, size: ByteSize) -> String {
    if written == size {
        // The files are not on the disk yet, which can take longer than the copy.
        return format!("{size} copied, waiting for the storage");
    }
    format!("{}% of {size} copied", percentage(written, size))
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::{env, fs, process};

    use kiln_sdk::Client;

    use super::*;

    #[test]
    fn a_vm_that_does_not_answer_delays_nothing() {
        let path = env::temp_dir().join(format!("kiln-progress-{}", process::id()));
        // The kernel accepts the connection, but nobody answers the request.
        let _listener = UnixListener::bind(&path).unwrap();
        let client = VmClient::new(Client::new(&path), "web".into(), "web".into());
        let started = Instant::now();
        let line = ProgressLine::start(&client, io::sink());
        assert!(line.is_some());
        drop(line);
        let elapsed = started.elapsed();
        fs::remove_file(path).unwrap();
        assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    }

    #[test]
    fn a_line_contains_the_percentage_and_the_size() {
        let size = ByteSize::from_gib(8);
        assert_eq!(line(ByteSize::from_gib(2), size), "25% of 8GiB copied");
        assert_eq!(line(size, size), "8GiB copied, waiting for the storage");
    }
}
