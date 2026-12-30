//! Tests of the server with real sockets.

mod events;
mod failed_accept;
mod migration;
mod postponed;
mod snapshots;
mod tracing;
mod upgrades;

use std::fs;
use std::io::{Read, Write};
#[cfg(target_os = "linux")]
use std::net::Shutdown;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use kiln_test_files::TestDirectory;
use kiln_unix_socket::send_with_files;
use rustix::event::poll;

use super::*;
use crate::{Feature, SavingState, SimulatedService, SnapshotFormats};

/// A directory that is removed at the end of the test.
struct Directory(TestDirectory);

impl Directory {
    fn new() -> Self {
        Self(TestDirectory::new("api"))
    }

    fn socket(&self) -> PathBuf {
        self.0.join("api")
    }
}

/// Serves until the client has received at least `count` bytes or the connection has ended. Returns
/// the received text.
fn receive(server: &mut Server, client: &mut UnixStream, count: usize) -> String {
    client.set_nonblocking(true).unwrap();
    let mut service = SimulatedService::default();
    let mut received = Vec::new();
    while received.len() < count {
        server.serve(&mut service);
        let mut bytes = [0; 4096];
        match client.read(&mut bytes) {
            Ok(0) => break,
            Ok(length) => received.extend_from_slice(&bytes[..length]),
            Err(error) => assert_eq!(error.kind(), ErrorKind::WouldBlock),
        }
    }
    String::from_utf8(received).unwrap()
}

/// Returns the version document of the test servers.
fn version() -> Version {
    Version::new("1.2.3", &[Feature::Pause], SnapshotFormats::default())
}

const LIST: &str = "GET /v1/vms HTTP/1.1\r\n\r\n";

#[test]
fn requests_can_be_pipelined_and_arrive_in_pieces() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    let service = &mut SimulatedService::default();
    for byte in LIST.as_bytes() {
        client.write_all(&[*byte]).unwrap();
        server.serve(service);
    }
    let answer = receive(&mut server, &mut client, 1);
    assert!(answer.ends_with("{\"vms\":[]}"), "{answer}");
    client.write_all(LIST.repeat(3).as_bytes()).unwrap();
    let answers = receive(&mut server, &mut client, 3 * answer.len());
    assert_eq!(answers, answer.repeat(3));
}

#[test]
fn a_passed_listener_becomes_non_blocking() {
    let directory = Directory::new();
    let listener = UnixListener::bind(directory.socket()).unwrap();
    let mut server = Server::with_listener(listener, version()).unwrap();
    // No client has connected.
    server.serve(&mut SimulatedService::default());
    assert_eq!(server.files().count(), 1);
}

#[test]
fn an_expected_continue_is_sent_once() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    let head = "POST /v1/vms HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\n";
    client.write_all(head.as_bytes()).unwrap();
    let answer = receive(&mut server, &mut client, 1);
    assert_eq!(answer, "HTTP/1.1 100 Continue\r\n\r\n");
    client.write_all(b"{}").unwrap();
    let answer = receive(&mut server, &mut client, 1);
    assert!(answer.starts_with("HTTP/1.1 422 "), "{answer}");
}

#[test]
fn a_connection_ends_after_a_malformed_request() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    client.write_all(b"HELLO\r\n\r\n").unwrap();
    let answer = receive(&mut server, &mut client, usize::MAX);
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
    assert!(answer.contains("Connection: close\r\n"), "{answer}");
    assert_eq!(server.files().count(), 1);
}

#[test]
fn the_response_to_a_head_request_has_no_body() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    let requests = format!("HEAD /v1/vms HTTP/1.1\r\n\r\n{LIST}");
    client.write_all(requests.as_bytes()).unwrap();
    server.serve(&mut SimulatedService::default());
    let answers = receive(&mut server, &mut client, 1);
    let (first, second) = answers.split_once("\r\n\r\n").unwrap();
    assert!(first.starts_with("HTTP/1.1 405 "), "{answers}");
    assert!(!first.contains("Content-Length: 0"), "{answers}");
    assert!(second.starts_with("HTTP/1.1 200 "), "{answers}");
}

#[test]
fn a_new_client_is_answered_in_the_turn_that_accepts_it() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    client
        .write_all(b"GET /v1/version HTTP/1.1\r\nHost: kiln\r\n\r\n")
        .unwrap();
    server.serve(&mut SimulatedService::default());
    client.set_nonblocking(true).unwrap();
    let mut answer = [0; 15];
    client.read_exact(&mut answer).unwrap();
    assert_eq!(&answer, b"HTTP/1.1 200 OK");
}

#[test]
fn the_number_of_clients_is_limited() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut SimulatedService::default();
    let connect = || UnixStream::connect(directory.socket()).unwrap();
    let mut clients: Vec<_> = (0..MAX_CONNECTIONS).map(|_| connect()).collect();
    server.serve(service);
    let mut last = connect();
    last.write_all(LIST.as_bytes()).unwrap();
    server.serve(service);
    // The server has nothing to do, so its caller is not woken for the last client.
    let mut files: Vec<_> = server.files().collect();
    assert_eq!(files.len(), MAX_CONNECTIONS);
    let now = rustix::event::Timespec::default();
    assert_eq!(poll(&mut files, Some(&now)), Ok(0));
    drop(files);
    clients.pop();
    assert!(receive(&mut server, &mut last, 1).starts_with("HTTP/1.1 200 "));
}

/// Requests a snapshot of the VM `web`, with its files at these positions.
fn ask_for_snapshot(socket: &Path, positions: [usize; 2], files: &[BorrowedFd<'_>]) -> UnixStream {
    let client = UnixStream::connect(socket).unwrap();
    let [state, memory] = positions;
    let body = format!("{{\"state\":{{\"fd\":{state}}},\"memory\":{{\"fd\":{memory}}}}}");
    let length = body.len();
    let head = format!("POST /v1/vms/web/snapshots HTTP/1.1\r\nContent-Length: {length}\r\n\r\n");
    let request = head + &body;
    let sent = send_with_files(&client, request.as_bytes(), files).unwrap();
    assert_eq!(sent, request.len());
    client
}

#[test]
fn a_new_vm_receives_the_files_in_its_spec_and_its_networks() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let file = fs::File::open("/dev/null").unwrap();
    let body = r#"{"spec":{"boot":{"kernel":"/dev/fd/9"},"disks":[{"path":"/dev/fd/4"}]},
        "networks":{"net0":{"device":{"fd":12},"rules":{"fd":7},"mtu":1500}}}"#;
    let request = format!(
        "POST /v1/vms HTTP/1.1\r\nHost: kiln\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    for (count, status) in [(0, "422"), (3, "422"), (5, "422"), (4, "201")] {
        let mut client = UnixStream::connect(directory.socket()).unwrap();
        send_with_files(&client, request.as_bytes(), &vec![file.as_fd(); count]).unwrap();
        let answer = receive(&mut server, &mut client, 1);
        let expected = format!("HTTP/1.1 {status} ");
        assert!(answer.starts_with(&expected), "{count}: {answer}");
        assert_eq!(answer.contains("KILN-E0416"), status == "422", "{answer}");
    }
}

/// Returns a service with a VM.
fn service_with_vm() -> SimulatedService {
    let spec = serde_json::json!({
        "spec": { "name": "web", "boot": { "kernel": "/vmlinux" } },
    });
    let mut service = SimulatedService::default();
    let created = service.create(serde_json::from_value(spec).unwrap(), Vec::new());
    assert!(matches!(created, Ok(crate::Creation::New(_))));
    service
}
