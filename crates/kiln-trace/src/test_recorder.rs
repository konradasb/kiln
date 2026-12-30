//! A recorder for tests, which keeps the spans of this process.

use std::os::unix::net::UnixDatagram;
use std::sync::{LazyLock, Mutex, PoisonError};

use rustix::net::sockopt::{set_socket_recv_buffer_size, set_socket_send_buffer_size};

use crate::{MAX_RECORD_SIZE, SpanRecord, TraceId, record_to};

/// The size of the socket buffers, which must hold the spans of all tests between two reads.
const BUFFER_SIZE: usize = 256 << 10;

/// The receiving side of the socket, and the spans that were received so far.
static RECORDED: LazyLock<Mutex<(UnixDatagram, Vec<SpanRecord>)>> = LazyLock::new(|| {
    let (sender, receiver) = new_pair();
    record_to(sender.into(), None);
    Mutex::new((receiver, Vec::new()))
});

/// Creates the socket.
#[expect(clippy::unwrap_used, reason = "a test fails by panicking")]
fn new_pair() -> (UnixDatagram, UnixDatagram) {
    let (sender, receiver) = UnixDatagram::pair().unwrap();
    for socket in [&sender, &receiver] {
        socket.set_nonblocking(true).unwrap();
        set_socket_send_buffer_size(socket, BUFFER_SIZE).unwrap();
        set_socket_recv_buffer_size(socket, BUFFER_SIZE).unwrap();
    }
    (sender, receiver)
}

/// Returns all spans of a trace that this process has recorded since the first call, in the order
/// of their ends. The first call turns recording on.
///
/// # Panics
///
/// Panics if a recorded span is invalid.
#[must_use]
#[expect(clippy::unwrap_used, reason = "a test fails by panicking")]
pub fn recorded_spans(trace: TraceId) -> Vec<SpanRecord> {
    let mut recorded = RECORDED.lock().unwrap_or_else(PoisonError::into_inner);
    let (receiver, spans) = &mut *recorded;
    let mut document = [0; MAX_RECORD_SIZE];
    while let Ok(count) = receiver.recv(&mut document) {
        spans.push(serde_json::from_slice(&document[..count]).unwrap());
    }
    let spans = spans.iter().filter(|span| span.trace_id == trace);
    spans.cloned().collect()
}
