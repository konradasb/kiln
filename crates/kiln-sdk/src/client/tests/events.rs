//! Tests of the event stream.

use super::*;
use crate::endpoint::Connection;
use crate::exchange::{Body, Framing};
use crate::timed_stream::{Limits, TimedStream};

#[test]
fn events_end_with_the_vm() {
    let served = Served::start();
    let client = &served.client;
    let error = client.events("web", None).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
    client.create(&request("/vmlinux")).unwrap();
    let mut events = client.events("web", None).unwrap();
    let first = events.next().unwrap().unwrap();
    assert_eq!(first.change, Change::Created);
    client.start("web").unwrap();
    assert_eq!(events.next().unwrap().unwrap().change, Change::Started);
    let mut later = client.events("web", Some(first.id)).unwrap();
    assert_eq!(later.next().unwrap().unwrap().change, Change::Started);
    client.delete("web").unwrap();
    let last = events.next().unwrap().unwrap().change;
    assert!(matches!(last, Change::Stopped { .. }), "{last:?}");
    assert!(events.next().is_none());
}

/// Returns the events that a client reads from `stream`.
fn events_in(stream: Vec<u8>) -> Vec<Result<Event, Error>> {
    let (client, mut server) = UnixStream::pair().unwrap();
    let sending = thread::spawn(move || {
        // The write fails if the client has already stopped reading.
        let _ = server.write_all(&stream);
    });
    let client = Connection::Socket(TimedStream::new(client, Limits::default()));
    let events = Events::new(Body::new(client, Framing::Connection))
        .take(3)
        .collect();
    sending.join().unwrap();
    events
}

#[test]
fn unknown_events_are_accepted_and_invalid_ones_refused() {
    let known = r#"{"id":1,"time":"t","type":"paused"}"#;
    let new = r#"{"id":2,"time":"t","type":"on-fire","where":"cpu"}"#;
    let stream = format!(": hello\nretry: 5\n\nid: 1\ndata: {known}\n\ndata:{new}\n\ndata: {{");
    let events: Result<Vec<_>, _> = events_in(stream.into_bytes()).into_iter().collect();
    let changes: Vec<_> = events
        .unwrap()
        .into_iter()
        .map(|event| event.change)
        .collect();
    assert_eq!(changes, [Change::Paused, Change::Unknown]);
    for nonsense in [b"data: {}\n\n".to_vec(), vec![b'x'; 2 << 20]] {
        let first = events_in(nonsense).into_iter().next().unwrap();
        assert!(matches!(first, Err(Error::InvalidResponse(_))), "{first:?}");
    }
}
