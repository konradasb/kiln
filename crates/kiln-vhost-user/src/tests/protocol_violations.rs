//! Tests of the connection with a peer that violates the protocol.

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::thread;

use kiln_event_loop::Progress;
use kiln_unix_socket::send_with_files;
use zerocopy::IntoBytes;

use super::*;
use crate::back_end::BackEnd;
use crate::connection::Connection;
use crate::message::{Answer, CONFIGURATION_CHANGED, Header, RecordLayout, Request};
use crate::transfer::receive;

/// The time limit of the connections.
const TIME_LIMIT: Duration = Duration::from_millis(100);

/// Returns a connection and its peer.
fn connected() -> (Connection, UnixStream) {
    let (own, other) = UnixStream::pair().unwrap();
    own.set_nonblocking(true).unwrap();
    (Connection::new(own, TIME_LIMIT), other)
}

/// Asks for the features, and returns the error if the peer sends these bytes.
fn error_after(bytes: &[u8]) -> BackEndError {
    let (mut connection, mut other) = connected();
    other.write_all(bytes).unwrap();
    connection.ask(Request::Features, &[]).unwrap_err()
}

/// Passes the socket for requests of the back end to the peer, and returns it.
fn request_socket(connection: &mut Connection, other: &UnixStream) -> UnixStream {
    connection.accept_requests().unwrap();
    let deadline = Instant::now() + TIME_LIMIT;
    let mut message = receive(other, deadline, "the socket", |_| Ok(())).unwrap();
    message.files.pop().unwrap().into()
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
fn a_sequence_of_exchanges_can_have_a_common_limit() {
    let (own, _other) = UnixStream::pair().unwrap();
    own.set_nonblocking(true).unwrap();
    let mut connection = Connection::new(own, Duration::from_secs(60));
    let start = Instant::now();
    connection.finish_by(start.checked_add(TIME_LIMIT));
    for _ in 0..3 {
        let error = connection.ask(Request::Features, &[]).unwrap_err();
        assert!(matches!(error, BackEndError::Timeout { .. }), "{error}");
    }
    assert!(start.elapsed() < 20 * TIME_LIMIT);
}

#[test]
fn a_large_reply_is_refused() {
    for size in [1025, u32::MAX] {
        let error = error_after(reply(size).as_bytes());
        assert!(matches!(error, BackEndError::Protocol { .. }), "{error}");
    }
    // The front end waits for the payload of the largest reply.
    let error = error_after(reply(1024).as_bytes());
    assert!(matches!(error, BackEndError::Timeout { .. }), "{error}");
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
    let (mut connection, other) = connected();
    drop(other);
    assert!(matches!(connection.check(), Err(BackEndError::Closed)));
    let error = connection.ask(Request::Features, &[]).unwrap_err();
    assert!(matches!(error, BackEndError::Closed), "{error}");

    // The peer ends without reading the request, which Linux reports as a reset.
    let (mut connection, other) = connected();
    let deadline = connection.begin_exchange(Request::Features).unwrap();
    drop(other);
    let error = connection.receive_reply(Request::Features, deadline);
    assert!(matches!(error, Err(BackEndError::Closed)), "{error:?}");
}

#[test]
fn a_rejected_request_is_reported() {
    let (mut connection, mut other) = connected();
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
fn a_connection_without_results_waits_for_the_execution_of_all_requests() {
    let (mut connection, mut other) = connected();
    let error = connection.settle().unwrap_err();
    assert!(matches!(error, BackEndError::Timeout { .. }), "{error}");
    let answer = [reply(8).as_bytes(), &[0; 8]].concat();
    other.write_all(&answer).unwrap();
    connection.settle().unwrap();
    // The results already show that the requests were executed.
    connection.expect_results();
    connection.settle().unwrap();
}

#[test]
fn a_reply_with_the_wrong_size_or_files_is_refused() {
    let (mut connection, mut other) = connected();
    connection.expect_results();
    let header = Header::of_reply(Request::Begin.number(), 4);
    let result = [header.as_bytes(), &[0; 4]].concat();
    other.write_all(&result).unwrap();
    let error = connection.tell(Request::Begin, &[], &[]).unwrap_err();
    assert!(matches!(error, BackEndError::Protocol { .. }), "{error}");

    let (mut connection, other) = connected();
    let message = [reply(8).as_bytes(), &[0; 8]].concat();
    send_with_files(&other, &message, &[other.as_fd(); 2]).unwrap();
    let error = connection.ask(Request::Features, &[]).unwrap_err();
    assert!(matches!(error, BackEndError::Protocol { .. }), "{error}");
}

#[test]
fn the_files_of_an_incomplete_reply_are_limited() {
    let (mut connection, other) = connected();
    for byte in reply(8).as_bytes() {
        send_with_files(&other, &[*byte], &[other.as_fd(); 64]).unwrap();
    }
    let error = connection.ask(Request::Features, &[]).unwrap_err();
    assert!(matches!(error, BackEndError::Protocol { .. }), "{error}");
}

#[test]
fn a_reply_without_a_request_is_refused() {
    let (connection, mut other) = connected();
    connection.check().unwrap();
    other.write_all(reply(0).as_bytes()).unwrap();
    let error = connection.check().unwrap_err();
    assert!(matches!(error, BackEndError::Protocol { .. }), "{error}");
}

#[test]
fn a_record_without_a_file_is_refused() {
    let (connection, mut other) = connected();
    let layout = RecordLayout {
        size: 4096,
        position: 0,
        queue_count: 1,
        queue_size: 16,
        padding: 0,
    };
    let replies = [
        (Request::Features, HAS_PROTOCOL_FEATURES.as_bytes()),
        (
            Request::ProtocolFeatures,
            protocol::REQUEST_RECORD.as_bytes(),
        ),
        (Request::NewRecord, layout.as_bytes()),
    ];
    for (request, payload) in replies {
        let size = u32::try_from(payload.len()).unwrap();
        let header = Header::of_reply(request.number(), size);
        let message = [header.as_bytes(), payload].concat();
        other.write_all(&message).unwrap();
    }
    let mut back_end = BackEnd::negotiate(connection).unwrap();
    let error = back_end.new_record(1, 16).unwrap_err();
    assert!(matches!(error, BackEndError::Protocol { .. }), "{error}");
}

#[test]
fn a_peer_that_reads_nothing_is_a_timeout() {
    let (mut connection, _other) = connected();
    let error = loop {
        if let Err(error) = connection.tell(Request::Memory, &[0; 1024], &[]) {
            break error;
        }
    };
    assert!(matches!(error, BackEndError::Timeout { .. }), "{error}");
}

#[test]
fn only_the_socket_for_requests_ends_after_an_invalid_request() {
    let request = Header::of_request(CONFIGURATION_CHANGED, Answer::Needed, 0);
    let large = Header::of_request(CONFIGURATION_CHANGED, Answer::NotNeeded, 1025);
    for header in [request, large] {
        let (mut connection, other) = connected();
        let mut requests = request_socket(&mut connection, &other);
        requests.write_all(header.as_bytes()).unwrap();
        connection.answer_requests();
        // After the first request, the socket still contains the answer, so its end is an error.
        drop(requests);
        assert_eq!(connection.answer_requests(), Progress::Waiting);
        assert!(connection.request_socket().is_none());
        connection.check().unwrap();
    }
}

#[test]
fn a_flood_of_requests_does_not_extend_the_time_limit() {
    let (mut connection, other) = connected();
    let mut requests = request_socket(&mut connection, &other);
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

#[test]
fn slow_requests_do_not_extend_the_time_limit() {
    let (mut connection, other) = connected();
    let mut requests = request_socket(&mut connection, &other);
    let request = Header::of_request(CONFIGURATION_CHANGED, Answer::NotNeeded, 0);
    let (start, end) = request.as_bytes().split_at(4);
    let end_and_start = [end, start].concat();
    requests.write_all(start).unwrap();
    let slow = thread::spawn(move || {
        while requests.write_all(&end_and_start).is_ok() {
            thread::sleep(TIME_LIMIT * 3 / 5);
        }
    });
    let start = Instant::now();
    let error = connection.ask(Request::Features, &[]).unwrap_err();
    assert!(matches!(error, BackEndError::Timeout { .. }), "{error}");
    assert!(start.elapsed() < 20 * TIME_LIMIT);
    drop(connection);
    slow.join().unwrap();
}
