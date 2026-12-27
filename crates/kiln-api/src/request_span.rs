//! The trace span of a request.
//!
//! The names and attributes follow the semantic conventions of OpenTelemetry for HTTP servers. The
//! span contains neither the body of the request nor the details of an error, because both can
//! contain secrets of the client.

use kiln_trace::{Span, SpanKind, TraceContext};

use crate::Problem;
use crate::http::Response;

/// Begins the span of a request to a route.
///
/// A request that only reads has a span only if the client has sent a trace context. Otherwise each
/// poll of a monitoring system would create a trace.
pub(crate) fn begin(
    method: &'static str,
    route: &'static str,
    vm: &str,
    parent: Option<TraceContext>,
) -> Span {
    if !kiln_trace::is_recording() || method == "GET" && parent.is_none() {
        return Span::none();
    }
    let mut span = Span::begin(format!("{method} {route}"), SpanKind::Server, parent);
    span.set("http.request.method", method);
    span.set("http.route", route);
    if !vm.is_empty() {
        span.set("kiln.vm.name", vm);
    }
    span
}

/// Ends the span of a request with this response.
pub(crate) fn end(mut span: Span, response: &Response) {
    span.set("http.response.status_code", u64::from(response.status()));
    if let Some(code) = response.error_code() {
        span.set("error.type", code);
        span.fail();
    }
}

/// Ends the span of a request whose response has begun before the operation failed.
pub(crate) fn end_interrupted(mut span: Span, problem: &Problem) {
    span.set("error.type", problem.code.as_str());
    span.fail();
}
