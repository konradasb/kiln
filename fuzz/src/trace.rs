//! The spans that the trace exporter receives, and the header `traceparent` of API clients.

use arbitrary::Arbitrary;
use kiln_trace::{SpanRecord, TraceContext};

/// An input from another program.
#[derive(Arbitrary, Debug)]
enum Received<'data> {
    /// A packet from the VM process, which a guest may have compromised.
    Packet(&'data [u8]),
    /// The value of a `traceparent`.
    Context(&'data str),
}

/// Parses one input, and checks that the exported form is valid.
pub fn trace(data: &[u8]) {
    match crate::input(data) {
        Some(Received::Packet(packet)) => check_span(packet),
        Some(Received::Context(text)) => check_context(text),
        None => {}
    }
}

/// Checks that a valid span remains the same in the export request.
fn check_span(packet: &[u8]) {
    let Ok(span) = serde_json::from_slice::<SpanRecord>(packet) else {
        return;
    };
    let exported = serde_json::to_vec(&span).unwrap();
    // A file with traces has one request in each line, so a span must not start a new line.
    assert!(!exported.contains(&b'\n'));
    assert_eq!(
        serde_json::from_slice::<SpanRecord>(&exported).unwrap(),
        span
    );
}

/// Checks that a valid context has the length of version 0 and remains the same.
fn check_context(text: &str) {
    let Some(context) = TraceContext::parse(text) else {
        return;
    };
    let sent = context.to_string();
    // The header must not contain other bytes of the client.
    assert_eq!(sent.len(), 55);
    assert_eq!(TraceContext::parse(&sent), Some(context));
}
