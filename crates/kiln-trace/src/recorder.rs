//! The transfer of completed spans to the exporter.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::record::SpanRecord;

/// The recorder of this process, if recording is on. The children of a forked VM use the same
/// socket.
static RECORDER: OnceLock<Recorder> = OnceLock::new();

/// The sending side of the socket to the exporter.
struct Recorder {
    /// The socket, which transfers one packet for each span.
    socket: OwnedFd,
    /// The number of spans that did not fit into the socket.
    dropped: AtomicU64,
}

/// Turns recording on. Each completed span is sent to the socket as a JSON document of at most
/// [`MAX_RECORD_SIZE`](crate::MAX_RECORD_SIZE) bytes. The socket must be in non-blocking mode and
/// preserve the boundaries of packets. Has no effect if recording is already on.
pub fn record_to(socket: OwnedFd) {
    let recorder = Recorder {
        socket,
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

/// Returns the socket to the exporter, if recording is on. A forked process that records spans must
/// keep it open.
#[must_use]
pub fn recording_socket() -> Option<BorrowedFd<'static>> {
    RECORDER.get().map(|recorder| recorder.socket.as_fd())
}

/// Sends a completed span to the exporter. Drops and counts it if the exporter is too slow.
pub(crate) fn record(span: &SpanRecord) {
    let Some(recorder) = RECORDER.get() else {
        return;
    };
    // The serialisation of these types cannot fail.
    let Ok(document) = serde_json::to_vec(span) else {
        return;
    };
    // `write` is permitted for every confined thread, in contrast to `send`. The kernel accepts a
    // packet completely or not at all.
    if let Err(error) = rustix::io::write(&recorder.socket, &document) {
        let dropped = recorder.dropped.fetch_add(1, Ordering::Relaxed);
        let dropped = dropped.saturating_add(1);
        log::warn!("the trace exporter does not accept a span, {dropped} are lost: {error}");
    }
}
