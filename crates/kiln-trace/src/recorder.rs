//! The transfer of completed spans to the exporter.

use std::iter;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::io::Errno;

use crate::record::SpanRecord;

/// The recorder of this process, if recording is on. The children of a forked VM use the same
/// files.
static RECORDER: OnceLock<Recorder> = OnceLock::new();

/// The sending side of the socket to the exporter.
struct Recorder {
    /// The socket, which transfers one packet for each span.
    socket: OwnedFd,
    /// The file whose end tells the exporter that no process can send spans any more.
    presence: Option<OwnedFd>,
    /// The number of spans that did not fit into the socket.
    dropped: AtomicU64,
}

impl Recorder {
    /// Sends the document of a span. If the exporter does not accept it, returns the number of lost
    /// spans and the reason.
    fn send(&self, document: &[u8]) -> Result<(), (u64, Errno)> {
        // `write` is permitted for every confined thread, in contrast to `send`. The kernel accepts
        // a packet completely or not at all.
        let sent = rustix::io::write(&self.socket, document);
        sent.map(drop).map_err(|error| {
            let dropped = self.dropped.fetch_add(1, Ordering::Relaxed);
            (dropped.saturating_add(1), error)
        })
    }
}

/// Turns recording on. Each completed span is sent to the socket as a JSON document of at most
/// [`MAX_RECORD_SIZE`](crate::MAX_RECORD_SIZE) bytes. The socket must be in non-blocking mode and
/// preserve the boundaries of packets. Has no effect if recording is already on.
///
/// `presence` is another file that stays open as long as this process can send spans. Its other end
/// tells the receiver when all senders have ended, if the socket does not.
pub fn record_to(socket: OwnedFd, presence: Option<OwnedFd>) {
    let recorder = Recorder {
        socket,
        presence,
        dropped: AtomicU64::new(0),
    };
    // On failure, the socket of the first call remains.
    let _ = RECORDER.set(recorder);
}

/// Returns whether recording is on.
#[must_use]
pub fn is_recording() -> bool {
    RECORDER.get().is_some()
}

/// Returns the files that connect this process to the exporter, if recording is on. A forked
/// process that records spans must keep them open.
pub fn recording_files() -> impl Iterator<Item = BorrowedFd<'static>> {
    let recorder = RECORDER.get().into_iter();
    recorder
        .flat_map(|recorder| iter::once(&recorder.socket).chain(&recorder.presence))
        .map(AsFd::as_fd)
}

/// Sends a completed span to the exporter. Drops and counts it if the exporter is too slow or has
/// ended.
pub(crate) fn record(span: &SpanRecord) {
    let Some(recorder) = RECORDER.get() else {
        return;
    };
    // The serialisation of these types cannot fail.
    let Ok(document) = serde_json::to_vec(span) else {
        return;
    };
    if let Err((dropped, error)) = recorder.send(&document)
        && is_reported(dropped)
    {
        log::warn!("the trace exporter does not accept spans, {dropped} are lost: {error}");
    }
}

/// Returns whether the loss of this many spans is worth a warning. An exporter that has ended loses
/// all later spans, so a warning for each of them would fill the log.
fn is_reported(dropped: u64) -> bool {
    dropped.is_power_of_two()
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixDatagram;

    use super::*;

    #[test]
    fn warnings_about_lost_spans_become_rare() {
        let (socket, exporter) = UnixDatagram::pair().unwrap();
        let recorder = Recorder {
            socket: socket.into(),
            presence: None,
            dropped: AtomicU64::new(0),
        };
        recorder.send(b"{}").unwrap();
        drop(exporter);
        let losses = (0..1000).map(|_| recorder.send(b"{}").unwrap_err().0);
        let reported: Vec<_> = losses.filter(|dropped| is_reported(*dropped)).collect();
        assert_eq!(reported, [1, 2, 4, 8, 16, 32, 64, 128, 256, 512]);
    }
}
