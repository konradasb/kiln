//! Tests of the connection with a peer that violates the protocol.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::thread;

use kiln_event_loop::Progress;
use zerocopy::IntoBytes;

use super::*;
use crate::connection::{Connection, receive};
use crate::message::{Answer, CONFIGURATION_CHANGED, Header, Request};

/// The time limit of the connections.
const TIME_LIMIT: Duration = Duration::from_millis(100);

/// Asks for the features, and returns the error if the peer sends these bytes.
fn error_after(bytes: &[u8]) -> BackEndError {
    let (own, mut other) = UnixStream::pair().unwrap();
    own.set_nonblocking(true).unwrap();
    other.write_all(bytes).unwrap();
    let mut connection = Connection::new(own, TIME_LIMIT);
    connection.ask(Request::Features, &[]).unwrap_err()
}

/// Returns the header of a reply to the request for the features.
fn reply(size: u32) -> Header {
    Header::of_reply(Request::Features.number(), size)
}

#[test]
fn a_silent_peer_is_a_timeout() {
    for bytes in [&[][..], &reply(8).as_bytes()[..5], reply(8).as_bytes()] {
        let error = error_after(bytes);
        assert!(matches!(error, BackEndError::Timeout { .. }), "{error}");
    }
}

#[test]
fn a_large_reply_is_refused() {
    for size in [1025, u32::MAX] {
        let error = error_after(reply(size).as_bytes());
        assert!(matches!(error, BackEndError::Protocol { .. }), "{error}");
    }
}

#[test]
fn a_message_that_is_not_the_reply_is_refused() {
    let request = Header::of_request(Request::Features.number(), Answer::NotNeeded, 0);
    let to_another = Header::of_reply(Request::QueueCount.number(), 0);
    for header in [request, to_another] {
        let error = error_after(header.as_bytes());
        assert!(matches!(error, BackEndError::Protocol { .. }), "{error}");
    }
}

#[test]
fn a_closed_connection_is_reported() {
    let (own, other) = UnixStream::pair().unwrap();
    own.set_nonblocking(true).unwrap();
    drop(other);
    let mut connection = Connection::new(own, TIME_LIMIT);
    assert!(matches!(connection.check(), Err(BackEndError::Closed)));
    let error = connection.ask(Request::Features, &[]).unwrap_err();
    assert!(matches!(error, BackEndError::Closed), "{error}");
}

#[test]
fn a_rejected_request_is_reported() {
    let (own, mut other) = UnixStream::pair().unwrap();
    own.set_nonblocking(true).unwrap();
    let mut connection = Connection::new(own, TIME_LIMIT);
    connection.expect_results();
    let header = Header::of_reply(Request::Begin.number(), 8);
    let reply = [header.as_bytes(), 1_u64.as_bytes()].concat();
    other.write_all(&reply).unwrap();
    let error = connection.tell(Request::Begin, &[], &[]).unwrap_err();
    assert!(
        matches!(
            error,
            BackEndError::Rejected {
                request: "SET_OWNER"
            }
        ),
        "{error}"
    );
}

#[test]
fn a_flood_of_requests_does_not_extend_the_time_limit() {
    let (own, other) = UnixStream::pair().unwrap();
    own.set_nonblocking(true).unwrap();
    let mut connection = Connection::new(own, TIME_LIMIT);
    connection.accept_requests().unwrap();
    let deadline = Instant::now() + TIME_LIMIT;
    let mut message = receive(&other, deadline, "the socket", |_| Ok(())).unwrap();
    let mut requests = UnixStream::from(message.files.pop().unwrap());
    let mut answers = requests.try_clone().unwrap();
    let flood = thread::spawn(move || {
        let request = Header::of_request(CONFIGURATION_CHANGED, Answer::Needed, 0);
        while requests.write_all(request.as_bytes()).is_ok() {}
    });
    let reader = thread::spawn(move || while answers.read(&mut [0; 4096]).is_ok_and(|n| n > 0) {});

    // The other thread may not have sent anything yet.
    while connection.answer_requests() != Progress::More {}
    assert!(connection.take_change());
    let start = Instant::now();
    let error = connection.ask(Request::Features, &[]).unwrap_err();
    assert!(matches!(error, BackEndError::Timeout { .. }), "{error}");
    assert!(start.elapsed() < 20 * TIME_LIMIT);
    drop(connection);
    flood.join().unwrap();
    reader.join().unwrap();
}
