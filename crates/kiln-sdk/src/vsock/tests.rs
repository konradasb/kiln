//! Tests with a simulated Kiln that sends given replies.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::{fs, iter};

use kiln_test_files::unused_path;

use super::*;

/// Time limit for every wait.
const LONG: Duration = Duration::from_secs(5);

/// Connects a client to port 1024 of a guest. The simulated Kiln sends one of `replies` on each
/// connection. An empty reply means that it sends nothing.
fn connect<T>(
    answers: impl IntoIterator<Item = &'static str> + Send + 'static,
    client: impl FnOnce(&Path) -> T,
) -> T {
    let socket = unused_path("sdk-vsock");
    let listener = UnixListener::bind(&socket).unwrap();
    // The thread is not joined, because it may wait for a connection that never comes.
    thread::spawn(move || {
        for answer in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "connect 1024\n");
            // A client with an expired deadline closes the connection without a wait.
            let _ = stream.write_all(answer.as_bytes());
            if answer.is_empty() {
                // Waits until the client closes the connection.
                assert_eq!(reader.read_line(&mut line).unwrap(), 0);
            }
        }
    });
    let result = client(&socket);
    fs::remove_file(socket).unwrap();
    result
}

#[test]
fn a_closed_port_is_retried() {
    let answers = [
        "refused port-closed\n",
        "refused port-closed\n",
        "connected\nhello",
    ];
    let mut stream = connect(answers, |socket| connect_to_guest(socket, 1024, LONG)).unwrap();
    // Data that the guest sends immediately after the reply is not lost.
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    assert_eq!(text, "hello");
}

#[test]
fn retries_of_a_closed_port_end_at_the_timeout() {
    let answers = iter::repeat("refused port-closed\n");
    let timeout = Duration::from_millis(50);
    let error = connect(answers, |socket| connect_to_guest(socket, 1024, timeout)).unwrap_err();
    assert!(error.is_closed_port(), "{error}");
    // The result is the same if the last attempt receives no reply.
    let answers = ["refused port-closed\n", ""];
    let error = connect(answers, |socket| connect_to_guest(socket, 1024, timeout)).unwrap_err();
    assert!(error.is_closed_port(), "{error}");
}

#[test]
fn a_refusal_contains_the_reason() {
    for (answer, expected) in [
        ("refused port-closed\n", Refusal::PortClosed),
        (
            "refused too-many-connections\n",
            Refusal::TooManyConnections,
        ),
        ("refused on-fire\n", Refusal::Other("on-fire".to_owned())),
        ("what?\n", Refusal::Other("what?".to_owned())),
    ] {
        let deadline = deadline_after(LONG);
        let error = connect([answer], |socket| {
            GuestVsock::Socket(socket.to_owned()).connect_once(1024, deadline)
        });
        match error {
            Err(VsockError::Refused { port: 1024, reason }) => assert_eq!(reason, expected),
            other => unreachable!("{other:?}"),
        }
    }
}

#[test]
fn a_refusal_can_precede_the_request() {
    let socket = unused_path("sdk-vsock");
    let listener = UnixListener::bind(&socket).unwrap();
    let vsock = GuestVsock::Socket(socket.clone());
    let mut stream = vsock.open(deadline_after(LONG)).unwrap();
    let (mut server, _) = listener.accept().unwrap();
    server.write_all(b"refused too-many-connections\n").unwrap();
    drop(server);
    match request_port(&mut stream, 1024) {
        Err(VsockError::Refused { port: 1024, reason }) => {
            assert_eq!(reason, Refusal::TooManyConnections);
        }
        other => unreachable!("{other:?}"),
    }
    fs::remove_file(socket).unwrap();
}

#[test]
fn a_guest_without_a_driver_causes_a_timeout() {
    let timeout = Duration::from_millis(20);
    let error = connect([""], |socket| connect_to_guest(socket, 1024, timeout)).unwrap_err();
    assert!(matches!(error, VsockError::TimedOut), "{error}");
    let error = connect(["conn"], |socket| connect_to_guest(socket, 1024, LONG)).unwrap_err();
    assert!(matches!(error, VsockError::Interrupted(_)), "{error}");
}
