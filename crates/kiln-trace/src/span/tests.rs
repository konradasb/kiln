//! Tests of spans. All tests of this process share one recorder.

use std::thread;
use std::time::Duration;

use super::*;
use crate::{MAX_RECORD_SIZE, recorded_spans};

/// Begins a span with a trace of its own.
fn request() -> (Span, TraceId) {
    // The first call turns recording on.
    let _ = recorded_spans(TraceId::random().unwrap());
    let span = Span::begin("request", SpanKind::Server, None);
    let trace = span.context().unwrap().trace;
    (span, trace)
}

#[test]
fn operations_are_children_of_the_request() {
    let (span, trace) = request();
    let entered = span.enter();
    let result = in_span("outer", || {
        let context = current();
        let other = thread::spawn(move || {
            assert_eq!(current(), None);
            let _entered = enter(context);
            in_span("other thread", || thread::sleep(Duration::from_millis(2)));
        });
        other.join().unwrap();
        try_in_span("inner", || Err::<(), _>("reason"))
    });
    assert_eq!(result, Err("reason"));
    assert_eq!(current(), span.context());
    drop(entered);
    assert_eq!(current(), None);
    drop(span);

    let spans = recorded_spans(trace);
    let names: Vec<_> = spans.iter().map(|span| &*span.name).collect();
    assert_eq!(names, ["other thread", "inner", "outer", "request"]);
    let [other, inner, outer, request] = &spans[..] else {
        unreachable!()
    };
    assert_eq!(request.parent_span_id, None);
    assert_eq!(outer.parent_span_id, Some(request.span_id));
    assert_eq!(inner.parent_span_id, Some(outer.span_id));
    assert_eq!(other.parent_span_id, Some(outer.span_id));
    assert_eq!(inner.status, Some(Status::ERROR));
    assert_eq!(outer.status, None);
    assert!(request.start_time_unix_nano <= outer.start_time_unix_nano);
    let duration = other.end_time_unix_nano.0 - other.start_time_unix_nano.0;
    assert!(duration >= 2_000_000, "{duration}");
}

#[test]
fn a_client_determines_the_trace() {
    let (_, _) = request();
    let trace = TraceId::random().unwrap();
    let parent = |is_sampled| TraceContext {
        trace,
        span: SpanId::random().unwrap(),
        is_sampled,
    };
    let unsampled = Span::begin("unsampled", SpanKind::Server, Some(parent(false)));
    assert_eq!(unsampled.context(), None);
    {
        let _entered = unsampled.enter();
        in_span("child of an unsampled span", || {});
    }
    drop(unsampled);
    let parent = parent(true);
    drop(Span::begin("sampled", SpanKind::Server, Some(parent)));
    let spans = recorded_spans(trace);
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].parent_span_id, Some(parent.span));
}

#[test]
fn there_is_no_span_outside_a_request() {
    let (_, _) = request();
    assert_eq!(Span::child("the guest did something").context(), None);
}

#[test]
fn the_size_of_a_span_is_limited() {
    let (mut span, trace) = request();
    // Each control character has six bytes in JSON.
    let text = "\u{1}".repeat(10_000);
    span.set("text", text.as_str());
    span.set("multibyte", "ė".repeat(10_000).as_str());
    span.set("number", u64::MAX);
    drop(span);
    let spans = recorded_spans(trace);
    let document = serde_json::to_string(&spans[0]).unwrap();
    assert!(document.len() < MAX_RECORD_SIZE, "{}", document.len());
    assert!(!document.contains('\u{1}'));
    assert!(document.contains(r#"{"key":"number","value":{"intValue":"18446744073709551615"}}"#));
}

#[test]
fn a_span_has_the_encoding_of_otlp() {
    let document = r#"{"traceId":"4bf92f3577b34da6a3ce929d0e0e4736","spanId":"00f067aa0ba902b7","parentSpanId":"00f067aa0ba902b8","name":"POST /v1/vms","kind":2,"startTimeUnixNano":"1798050795832000000","endTimeUnixNano":"1798050795833000000","attributes":[{"key":"http.request.method","value":{"stringValue":"POST"}}],"status":{"code":2}}"#;
    let span: SpanRecord = serde_json::from_str(document).unwrap();
    assert_eq!(span.kind, SpanKind::Server);
    assert_eq!(span.status, Some(Status::ERROR));
    assert_eq!(serde_json::to_string(&span).unwrap(), document);
    for (part, other) in [
        ("\"kind\":2", "\"kind\":9"),
        ("00f067aa0ba902b7", "0000000000000000"),
        ("\"status\"", "\"unknown\""),
        ("\"1798050795832000000\"", "\"soon\""),
    ] {
        let invalid = document.replace(part, other);
        assert!(serde_json::from_str::<SpanRecord>(&invalid).is_err());
    }
}
