//! Tests with a simulated host.

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::thread;

use kiln_agent_protocol::{Entry, EntryKind};
use kiln_test_files::TestDirectory;
use rustix::net::{AddressFamily, SocketType, socket};

use super::*;

/// Sends messages over a new connection, and returns all responses.
fn exchange(messages: Vec<FromHost>) -> Vec<FromGuest> {
    let (host, guest) = UnixStream::pair().unwrap();
    let agent =
        thread::spawn(move || serve(&File::from(OwnedFd::from(guest)), &Services::default()));
    let mut host = &host;
    for message in messages {
        message.write(&mut host).unwrap();
    }
    let mut answers = Vec::new();
    while let Some(answer) = FromGuest::read(&mut host).unwrap() {
        answers.push(answer);
    }
    host.shutdown(std::net::Shutdown::Both).unwrap();
    agent.join().unwrap().unwrap();
    answers
}

fn reason(answers: &[FromGuest]) -> Reason {
    match answers {
        [FromGuest::Refused(refusal)] => refusal.reason,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_host_without_a_request_does_not_keep_its_connection() {
    for beginning in [&b""[..], b"\x01\x10"] {
        let (host, guest) = UnixStream::pair().unwrap();
        let agent = thread::spawn(move || {
            let connection = File::from(OwnedFd::from(guest));
            serve_within(Duration::from_millis(50), &connection, &Services::default())
        });
        let mut host = &host;
        host.set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        host.write_all(beginning).unwrap();
        let answer = FromGuest::read(&mut host).unwrap().unwrap();
        assert_eq!(reason(&[answer]), Reason::InvalidRequest);
        host.shutdown(std::net::Shutdown::Both).unwrap();
        agent.join().unwrap().unwrap();
    }
}

#[test]
fn files_go_in_and_out() {
    let directory = TestDirectory::new("files");
    let path = directory.to_str().unwrap().to_owned();
    let entry = Entry {
        path: Vec::new(),
        kind: EntryKind::File,
        mode: 0o640,
    };
    let answers = exchange(vec![
        FromHost::Request(Request::WriteFiles {
            path: path.clone(),
            name: "new".to_owned(),
        }),
        FromHost::Entry(entry.clone()),
        FromHost::Input(b"text".to_vec()),
        FromHost::Input(Vec::new()),
    ]);
    assert_eq!(answers, [FromGuest::Ended(Ending::Exited(0))]);

    let path = format!("{path}/new");
    let answers = exchange(vec![FromHost::Request(Request::ReadFiles { path })]);
    let expected = [
        FromGuest::Entry(entry),
        FromGuest::Output(b"text".to_vec()),
        FromGuest::Ended(Ending::Exited(0)),
    ];
    assert_eq!(answers, expected);
}

#[test]
fn the_host_learns_why_something_is_refused() {
    let read = |path: &str| {
        let path = path.to_owned();
        reason(&exchange(vec![FromHost::Request(Request::ReadFiles {
            path,
        })]))
    };
    assert_eq!(read("/nowhere"), Reason::NotFound);
    assert_eq!(read("/dev/null"), Reason::Failed);
    let attach = Request::AttachRunning { terminal: None };
    let attached = exchange(vec![FromHost::Request(attach)]);
    assert_eq!(reason(&attached), Reason::NoProgram);
    let first = exchange(vec![FromHost::Input(Vec::new())]);
    assert_eq!(reason(&first), Reason::InvalidRequest);
}

#[test]
fn input_after_the_last_message_is_discarded() {
    let (host, guest) = UnixStream::pair().unwrap();
    let agent =
        thread::spawn(move || serve(&File::from(OwnedFd::from(guest)), &Services::default()));
    let mut host = &host;
    let path = "/nowhere".to_owned();
    let request = FromHost::Request(Request::ReadFiles { path });
    request.write(&mut host).unwrap();
    let answer = FromGuest::read(&mut host).unwrap().unwrap();
    assert_eq!(reason(&[answer]), Reason::NotFound);
    for _ in 0..100 {
        FromHost::Input(vec![0; 60_000]).write(&mut host).unwrap();
    }
    assert_eq!(FromGuest::read(&mut host).unwrap(), None);
    host.shutdown(std::net::Shutdown::Write).unwrap();
    agent.join().unwrap().unwrap();
}

#[test]
fn a_connection_does_not_wait_forever_for_its_close() {
    let (_host, guest) = UnixStream::pair().unwrap();
    let guest = File::from(OwnedFd::from(guest));
    close(&guest, Duration::from_millis(20)).unwrap();
}

#[test]
fn the_host_can_close_a_connection_first() {
    // Like a vsock connection that the host has closed, this socket has no peer.
    let unconnected = socket(AddressFamily::INET, SocketType::STREAM, None).unwrap();
    close(&File::from(unconnected), Duration::ZERO).unwrap();
}

#[test]
fn the_host_can_close_a_connection_just_before_the_shutdown() {
    // Like a vsock connection in this state, a listener with a new client accepts the shutdown, is
    // readable, and then reports that it is not connected.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    close(&File::from(OwnedFd::from(listener)), CLOSE_TIMEOUT).unwrap();
}

#[test]
fn a_connection_can_end_without_a_request() {
    let (host, guest) = UnixStream::pair().unwrap();
    drop(host);
    serve(&File::from(OwnedFd::from(guest)), &Services::default()).unwrap();
}
