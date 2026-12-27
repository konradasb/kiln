//! Tests of the spans of requests.

use kiln_trace::{SpanRecord, TraceContext, recorded_spans};
use serde_json::{Value, json};

use super::*;

/// Returns the trace context of a client. Each test has a trace of its own.
fn client_context(test: u8) -> TraceContext {
    let header = format!("00-{test:032x}-00f067aa0ba902b7-01");
    let context = TraceContext::parse(&header).unwrap();
    // The first call turns recording on.
    assert_eq!(recorded_spans(context.trace), []);
    context
}

/// Returns a request with a trace context.
fn request(line: &str, context: &str, body: &str) -> Vec<u8> {
    let length = body.len();
    format!("{line} HTTP/1.1\r\nTraceparent: {context}\r\nContent-Length: {length}\r\n\r\n{body}")
        .into_bytes()
}

/// Returns the value of an attribute.
fn attribute(span: &SpanRecord, key: &str) -> Value {
    let mut attributes = span.attributes.iter();
    let attribute = attributes.find(|attribute| attribute.key == key);
    attribute.map_or(Value::Null, |attribute| json!(attribute.value))
}

#[test]
fn a_request_is_a_span_of_the_client() {
    let context = client_context(1);
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    let unsampled = context.to_string().replace("-01", "-00");
    for bytes in [
        request("GET /v1/vms", &context.to_string(), ""),
        request("GET /v1/vms", &unsampled, ""),
        // A server ignores an invalid context.
        request("GET /v1/vms", "00-invalid", ""),
        request("GET /unknown", &context.to_string(), ""),
        request("POST /v1/vms/web/pause", &context.to_string(), ""),
    ] {
        client.write_all(&bytes).unwrap();
        let answer = receive(&mut server, &mut client, 1);
        assert!(answer.starts_with("HTTP/1.1 "), "{answer}");
    }

    let spans = recorded_spans(context.trace);
    let [list, pause] = &spans[..] else {
        panic!("{spans:?}")
    };
    assert_eq!(list.name, "GET /v1/vms");
    assert_eq!(list.parent_span_id, Some(context.span));
    assert_eq!(list.status, None);
    let status = attribute(list, "http.response.status_code");
    assert_eq!(status, json!({ "intValue": "200" }));

    assert_eq!(pause.name, "POST /v1/vms/{vm}/pause");
    assert!(pause.status.is_some());
    for (key, value) in [
        ("http.request.method", "POST"),
        ("http.route", "/v1/vms/{vm}/pause"),
        ("kiln.vm.name", "web"),
        ("error.type", "KILN-E0302"),
    ] {
        assert_eq!(attribute(pause, key), json!({ "stringValue": value }));
    }
}

#[test]
fn a_span_contains_no_content_of_a_request() {
    let context = client_context(2);
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    let body = r#"{ "spec": { "name": "web", "secret": "word" } }"#;
    let bytes = request("POST /v1/vms", &context.to_string(), body);
    client.write_all(&bytes).unwrap();
    let answer = receive(&mut server, &mut client, 1);
    assert!(answer.contains("secret"), "{answer}");
    let spans = recorded_spans(context.trace);
    assert_eq!(spans.len(), 1);
    assert!(!format!("{spans:?}").contains("secret"));
}

#[test]
fn the_span_of_a_snapshot_ends_with_the_snapshot() {
    let context = client_context(3);
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let line = "POST /v1/vms/web/snapshots";
    let bytes = request(line, &context.to_string(), r#"{"stream":{"disks":[]}}"#);
    for (index, outcome) in [SavingState::Done, SavingState::Writing].iter().enumerate() {
        let mut client = UnixStream::connect(directory.socket()).unwrap();
        client.write_all(&bytes).unwrap();
        server.serve(service);
        assert_eq!(service.saving, SavingState::Writing);
        assert_eq!(recorded_spans(context.trace).len(), index);
        // The client cancels the second snapshot.
        service.saving = *outcome;
        drop(client);
        server.serve(service);
        let spans = recorded_spans(context.trace);
        assert_eq!(spans.len(), index + 1);
        assert_eq!(spans[index].status.is_some(), index == 1);
    }
}
