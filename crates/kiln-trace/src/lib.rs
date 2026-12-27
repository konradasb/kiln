//! Trace spans for the operations of a VM, in the data model of OpenTelemetry.
//!
//! A span exists only as a part of a request: the server of the API and the command line begin one
//! for each request with [`Span::begin`], and the operations that the request causes are its
//! children ([`in_span`]). An operation that a guest causes has no request, so a guest cannot
//! create spans.
//!
//! Recording is off until [`record_to`] sets a socket. All functions then return after a read of a
//! thread-local variable. With a socket, each completed span is a packet to the exporter, which is
//! another process. The packet is dropped if the socket is full, so a slow exporter never delays
//! a VM.
#![forbid(unsafe_code)]

mod context;
mod random;
mod record;
mod recorder;
mod span;
#[cfg(any(test, feature = "test-recorder"))]
mod test_recorder;

pub use context::{SpanId, TraceContext, TraceId};
pub use record::{AttributeValue, MAX_RECORD_SIZE, SpanKind, SpanRecord};
pub use recorder::{is_recording, record_to, recording_socket};
pub use span::{Entered, Span, current, enter, in_span, try_in_span};
#[cfg(any(test, feature = "test-recorder"))]
pub use test_recorder::recorded_spans;
