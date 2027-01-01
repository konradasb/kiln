//! Tests with a simulated agent.

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::thread::JoinHandle;

use kiln_agent_protocol::Refusal;
use kiln_test_files::unused_path;

use super::*;

/// Starts an agent that handles each connection with the next of these functions.
fn agent_with<T: Send + 'static>(
    conversations: Vec<Box<dyn FnOnce(UnixStream) -> T + Send>>,
) -> (GuestAgent, JoinHandle<Vec<T>>, PathBuf) {
    let socket = unused_path("sdk-tcp");
    let listener = UnixListener::bind(&socket).unwrap();
    let guest = thread::spawn(move || {
        let handle = |conversation: Box<dyn FnOnce(UnixStream) -> T + Send>| {
            let (stream, _) = listener.accept().unwrap();
            // One byte at a time, so that no byte of the messages is lost.
            let mut line = String::new();
            let mut reader = BufReader::with_capacity(1, &stream);
            reader.read_line(&mut line).unwrap();
            (&stream).write_all(b"connected\n").unwrap();
            let request = FromHost::read(&mut &stream).unwrap();
            let expected = FromHost::Request(Request::Connect { port: 80 });
            assert_eq!(request, Some(expected));
            conversation(stream)
        };
        conversations.into_iter().map(handle).collect()
    });
    (GuestAgent::new(&socket), guest, socket)
}

/// Connects to a server that `conversation` simulates.
fn connect<T: Send + 'static>(
    conversation: impl FnOnce(UnixStream) -> T + Send + 'static,
) -> (GuestConnection, JoinHandle<T>) {
    let handle = |stream: UnixStream| {
        say(&stream, &FromGuest::Connected);
        conversation(stream)
    };
    let (agent, guest, socket) = agent_with(vec![Box::new(handle)]);
    let connection = agent.connect(80).unwrap();
    fs::remove_file(socket).unwrap();
    let guest = thread::spawn(move || guest.join().unwrap().remove(0));
    (connection, guest)
}

fn say(mut stream: &UnixStream, message: &FromGuest) {
    message.write(&mut stream).unwrap();
}

fn output(content: &[u8]) -> FromGuest {
    FromGuest::Output(content.to_vec())
}

fn refusal(reason: Reason) -> FromGuest {
    let message = "for a reason".to_owned();
    FromGuest::Refused(Refusal { reason, message })
}

/// Receives the data of the host. Returns its size, and whether the host has sent the end.
fn receive_all(mut stream: &UnixStream) -> (usize, bool) {
    let mut size = 0;
    loop {
        match FromHost::read(&mut stream) {
            Ok(Some(FromHost::Input(content))) if content.is_empty() => return (size, true),
            Ok(Some(FromHost::Input(content))) => size += content.len(),
            Ok(None) | Err(_) => return (size, false),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn the_server_can_respond_after_the_end_of_the_request() {
    let (mut connection, guest) = connect(|stream| {
        let received = receive_all(&stream);
        say(&stream, &output(b"hello "));
        say(&stream, &output(b"world"));
        say(&stream, &output(b""));
        received
    });
    connection.write_all(&vec![0; 1_000_000]).unwrap();
    assert_eq!(connection.write(b"").unwrap(), 0);
    connection.shutdown(Shutdown::Write).unwrap();
    let error = connection.write(b"more").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    let mut response = String::new();
    connection.read_to_string(&mut response).unwrap();
    assert_eq!(response, "hello world");
    assert_eq!(connection.read(&mut [0]).unwrap(), 0);
    assert_eq!(guest.join().unwrap(), (1_000_000, true));
}

#[test]
fn dropping_a_connection_ends_the_data() {
    let (full, is_full) = channel();
    let (connection, guest) = connect(move |stream| {
        is_full.recv().unwrap();
        receive_all(&stream)
    });
    connection
        .set_write_timeout(Some(Duration::from_millis(1)))
        .unwrap();
    let mut sent = 0;
    while let Ok(count) = (&connection).write(&[0; 1000]) {
        sent += count;
    }
    full.send(()).unwrap();
    drop(connection);
    assert_eq!(guest.join().unwrap(), (sent, true));
}

#[test]
fn a_lost_connection_is_not_the_end_of_the_data() {
    let read = |answer: Option<FromGuest>| {
        let (mut connection, guest) = connect(move |stream| {
            say(&stream, &output(b"half"));
            if let Some(answer) = answer {
                say(&stream, &answer);
            }
        });
        guest.join().unwrap();
        let mut content = Vec::new();
        let error = connection.read_to_end(&mut content).unwrap_err();
        assert_eq!(content, b"half");
        error.kind()
    };
    assert_eq!(read(None), ErrorKind::UnexpectedEof);
    let reset = refusal(Reason::ConnectionReset);
    assert_eq!(read(Some(reset)), ErrorKind::ConnectionReset);
    assert_eq!(read(Some(FromGuest::Connected)), ErrorKind::Other);
}

#[test]
fn timeouts_lose_no_data() {
    let (timeout, is_timed_out) = channel();
    let (connection, guest) = connect(move |mut stream| {
        stream.write_all(b"\x05\x04\0\0\0te").unwrap();
        is_timed_out.recv().unwrap();
        stream.write_all(b"xt").unwrap();
        is_timed_out.recv().unwrap();
        receive_all(&stream)
    });
    // The guest continues after the first timeout in each direction.
    let count_timeout = |count: &mut u32| {
        if *count == 0 {
            timeout.send(()).unwrap();
        }
        *count += 1;
    };
    let limit = Some(Duration::from_millis(1));
    connection.set_read_timeout(limit).unwrap();
    connection.set_write_timeout(limit).unwrap();
    let mut timeouts = 0;
    let mut content = [0; 10];
    let count = loop {
        match (&connection).read(&mut content) {
            Err(error) if error.kind() == ErrorKind::WouldBlock => count_timeout(&mut timeouts),
            result => break result.unwrap(),
        }
    };
    assert_eq!(&content[..count], b"text");
    assert!(timeouts > 0);

    let content = vec![1; 100_000];
    let (mut sent, mut timeouts) = (0, 0);
    while sent < 5_000_000 {
        match (&connection).write(&content) {
            Err(error) if error.kind() == ErrorKind::WouldBlock => count_timeout(&mut timeouts),
            result => sent += result.unwrap(),
        }
    }
    assert!(timeouts > 0);
    connection.set_write_timeout(None).unwrap();
    connection.shutdown(Shutdown::Write).unwrap();
    assert_eq!(guest.join().unwrap(), (sent, true));
}

#[test]
fn a_shutdown_of_both_directions_wakes_a_reader() {
    let (connection, guest) = connect(|stream| receive_all(&stream));
    thread::scope(|scope| {
        let reader = scope.spawn(|| (&connection).read(&mut [0]));
        connection.shutdown(Shutdown::Both).unwrap();
        reader.join().unwrap().unwrap_err();
    });
    assert_eq!(guest.join().unwrap(), (0, true));
}

#[test]
fn an_abort_is_not_the_end_of_the_data() {
    let (mut connection, guest) = connect(|stream| receive_all(&stream));
    connection.write_all(b"half").unwrap();
    connection.abort().unwrap();
    drop(connection);
    assert_eq!(guest.join().unwrap(), (4, false));
}

#[test]
fn a_connection_waits_for_the_server() {
    let refuse = |stream: UnixStream| say(&stream, &refusal(Reason::PortClosed));
    let accept = |stream: UnixStream| say(&stream, &FromGuest::Connected);
    let (agent, guest, socket) =
        agent_with(vec![Box::new(refuse), Box::new(refuse), Box::new(accept)]);
    agent.connect(80).unwrap();
    guest.join().unwrap();
    fs::remove_file(socket).unwrap();
}

/// Returns the error of a connection to an agent that replies with `answer`, if any, and then
/// waits.
fn failure(answer: Option<FromGuest>) -> AgentError {
    let handle = move |stream: UnixStream| {
        if let Some(answer) = answer {
            say(&stream, &answer);
        }
        receive_all(&stream)
    };
    let (agent, guest, socket) = agent_with(vec![Box::new(handle)]);
    let agent = agent.with_timeout(Duration::from_millis(30));
    let error = agent.connect(80).unwrap_err();
    guest.join().unwrap();
    fs::remove_file(socket).unwrap();
    error
}

#[test]
fn each_failure_has_its_own_error() {
    let old = failure(Some(refusal(Reason::InvalidRequest)));
    assert!(matches!(old, AgentError::TooOld { .. }), "{old}");
    let failed = failure(Some(refusal(Reason::Failed)));
    assert!(matches!(failed, AgentError::Refused(_)), "{failed}");
    let other = failure(Some(output(b"text")));
    assert!(matches!(other, AgentError::UnexpectedMessage), "{other}");
    // An agent that does not reply cannot block the caller.
    let silent = failure(None);
    let AgentError::Broken(ProtocolError::Interrupted(error)) = silent else {
        panic!("{silent}");
    };
    assert_eq!(error.kind(), ErrorKind::TimedOut);
}
