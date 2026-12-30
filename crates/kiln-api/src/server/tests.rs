//! Tests of the server with real sockets.

mod failed_accept;
mod migration;
mod postponed;
mod tracing;

use std::fs;
use std::io::{Read, Write};
#[cfg(target_os = "linux")]
use std::net::Shutdown;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::{env, process};

use kiln_unix_socket::send_with_files;
use rustix::event::poll;

use super::*;
use crate::{Feature, SavingState, SimulatedService, SnapshotFormats};

/// A directory that is removed at the end of the test.
struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("kiln-api-{}-{number}", process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn socket(&self) -> PathBuf {
        self.0.join("api")
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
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

/// Requests an upgrade after another request, and sends `input` immediately.
fn upgrade(resource: &str, headers: &str, input: &str) -> (Server, UnixStream, String) {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    let mut service = SimulatedService::default();
    let spec = r#"{"spec":{"name":"web","boot":{"kernel":"/vmlinux"},"vsock":{"cid":3}}}"#;
    let create = format!(
        "POST /v1/vms HTTP/1.1\r\nContent-Length: {}\r\n\r\n{spec}",
        spec.len()
    );
    client.write_all(create.as_bytes()).unwrap();
    let request = format!("GET /v1/vms/web/{resource} HTTP/1.1\r\n{headers}\r\n{input}");
    client.write_all(request.as_bytes()).unwrap();
    server.serve(&mut service);
    client.set_nonblocking(true).unwrap();
    let mut answers = Vec::new();
    // This fails if the connection is still open.
    let _ = client.read_to_end(&mut answers);
    let answers = String::from_utf8(answers).unwrap();
    let (_, answer) = answers.split_once("HTTP/1.1 201 ").unwrap();
    let answer = answer.split_once("HTTP/1.1 ").unwrap().1.to_owned();
    (server, client, answer)
}

#[test]
fn a_connection_becomes_a_console() {
    let headers = "connection: keep-alive, upgrade\r\nupgrade: other, Kiln-Console\r\n";
    let (server, _client, answer) = upgrade("console", headers, "ls\n");
    let expected = "101 Switching Protocols\r\nConnection: Upgrade\r\n\
                    Upgrade: kiln-console\r\n\r\nhello ls\n";
    assert_eq!(answer, expected);
    // Only the listening socket remains.
    assert_eq!(server.files().count(), 1);
}

#[test]
fn a_connection_becomes_a_debugger_session() {
    let headers = "Connection: upgrade\r\nUpgrade: kiln-debugger\r\n";
    let (_, _client, answer) = upgrade("debugger", headers, "$?#3f");
    let expected = "101 Switching Protocols\r\nConnection: Upgrade\r\n\
                    Upgrade: kiln-debugger\r\n\r\n+$?#3f";
    assert_eq!(answer, expected);
}

#[test]
fn other_protocols_require_an_upgrade() {
    for resource in ["console", "vsock", "debugger"] {
        for headers in [
            "",
            &format!("Upgrade: kiln-{resource}\r\n"),
            "Connection: upgrade\r\nUpgrade: websocket\r\n",
        ] {
            let (_, _, answer) = upgrade(resource, headers, "");
            assert!(answer.starts_with("426 Upgrade Required\r\n"), "{answer}");
            let expected = format!("Upgrade: kiln-{resource}\r\n");
            assert!(answer.contains(&expected), "{answer}");
        }
    }
}

#[test]
fn a_vsock_client_must_wait_for_the_response() {
    let headers = "Connection: upgrade\r\nUpgrade: kiln-vsock\r\n";
    let (_, _, answer) = upgrade("vsock", headers, "connect 1024\n");
    assert!(answer.starts_with("400 Bad Request\r\n"), "{answer}");
}

/// A client of an event stream, and the numbers and types of the events that it has received.
struct Follower {
    client: UnixStream,
    received: String,
}

impl Follower {
    fn new(directory: &Directory, headers: &str) -> Self {
        let mut client = UnixStream::connect(directory.socket()).unwrap();
        client.set_nonblocking(true).unwrap();
        let request = format!("GET /v1/vms/web/events HTTP/1.1\r\n{headers}\r\n");
        client.write_all(request.as_bytes()).unwrap();
        Self {
            client,
            received: String::new(),
        }
    }

    /// Receives the available bytes. Returns whether the connection has ended.
    fn read(&mut self) -> bool {
        self.client.read_to_string(&mut self.received).is_ok()
    }

    fn events(&self) -> Vec<(u64, String)> {
        let documents = self.received.lines().filter_map(|line| {
            let document = line.strip_prefix("data: ")?;
            Some(serde_json::from_str::<serde_json::Value>(document).unwrap())
        });
        let events = documents.map(|event| {
            let kind = event["type"].as_str().unwrap().to_owned();
            (event["id"].as_u64().unwrap(), kind)
        });
        events.collect()
    }

    fn types(&self) -> Vec<String> {
        self.events().into_iter().map(|(_, kind)| kind).collect()
    }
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
fn a_snapshot_response_follows_its_completion() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let paths = ["state", "memory"].map(|name| directory.0.join(name));
    let files = paths.each_ref().map(|path| fs::File::create(path).unwrap());
    let files = files.each_ref().map(AsFd::as_fd);

    let mut client = ask_for_snapshot(&directory.socket(), [0, 1], &files);
    // Requests during the snapshot are answered afterwards, even if the client has shut down its
    // sending side.
    let last = LIST.replace("\r\n\r\n", "\r\nConnection: close\r\n\r\n");
    client.write_all(last.as_bytes()).unwrap();
    // macOS does not distinguish this from a disconnected client.
    #[cfg(target_os = "linux")]
    client.shutdown(Shutdown::Write).unwrap();
    client.set_nonblocking(true).unwrap();
    server.serve(service);
    server.serve(service);
    assert_eq!(service.saving, SavingState::Writing);
    assert!(server.has_output(), "the response is outstanding");
    let mut bytes = [0; 4096];
    let error = client.read(&mut bytes).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
    // The pending request does not wake the caller.
    let mut polled: Vec<_> = server.files().collect();
    let now = rustix::event::Timespec::default();
    assert_eq!(poll(&mut polled, Some(&now)), Ok(0));
    drop(polled);

    service.saving = SavingState::Done;
    server.serve(service);
    let answers = receive(&mut server, &mut client, usize::MAX);
    let (first, second) = answers.split_once("HTTP/1.1 200 ").unwrap();
    assert!(first.starts_with("HTTP/1.1 201 "), "{answers}");
    assert!(first.contains("\"memory_size\":\"512MiB\""), "{answers}");
    assert!(second.contains("\"vms\""), "{answers}");
    let written = paths.map(|path| fs::read_to_string(path).unwrap());
    assert_eq!(written, ["state", "memory"]);
}

#[test]
fn a_disconnect_cancels_the_snapshot() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let file = fs::File::create(directory.0.join("file")).unwrap();
    let files = [file.as_fd(), file.as_fd()];
    let client = ask_for_snapshot(&directory.socket(), [0, 1], &files);
    server.serve(service);
    assert_eq!(service.saving, SavingState::Writing);
    drop(client);
    let mut polled: Vec<_> = server.files().collect();
    let now = rustix::event::Timespec::default();
    assert_eq!(poll(&mut polled, Some(&now)), Ok(1), "the server wakes up");
    drop(polled);
    server.serve(service);
    assert_eq!(service.saving, SavingState::Idle);
    assert_eq!(server.files().count(), 1);
}

#[test]
fn a_snapshot_can_follow_a_cancelled_one_at_once() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let file = fs::File::create(directory.0.join("file")).unwrap();
    let files = [file.as_fd(), file.as_fd()];
    // The server finds the end of the first connection together with the requests on the second
    // and the third one.
    let mut waiting = UnixStream::connect(directory.socket()).unwrap();
    server.serve(service);
    let first = ask_for_snapshot(&directory.socket(), [0, 1], &files);
    server.serve(service);
    assert_eq!(service.saving, SavingState::Writing);
    drop(first);
    waiting.write_all(LIST.as_bytes()).unwrap();
    let mut second = ask_for_snapshot(&directory.socket(), [0, 1], &files);
    server.serve(service);
    assert_eq!(service.saving, SavingState::Writing);
    service.saving = SavingState::Done;
    server.serve(service);
    let answer = receive(&mut server, &mut second, 1);
    assert!(answer.starts_with("HTTP/1.1 201 "), "{answer}");
}

#[test]
fn requests_after_a_snapshot_stream_are_not_executed() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    let body = r#"{"stream":{}}"#;
    let length = body.len();
    let head = format!("POST /v1/vms/web/snapshots HTTP/1.1\r\nContent-Length: {length}");
    write!(
        client,
        "{head}\r\n\r\n{body}DELETE /v1/vms/web HTTP/1.1\r\n\r\n"
    )
    .unwrap();
    server.serve(service);
    // The client leaves when the stream ends, and another request reveals it.
    service.saving = SavingState::Done;
    drop(client);
    let mut other = UnixStream::connect(directory.socket()).unwrap();
    other.write_all(LIST.as_bytes()).unwrap();
    for _ in 0..3 {
        server.serve(service);
    }
    assert!(service.vm.is_some());
}

#[test]
fn a_snapshot_can_be_the_response() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let body = r#"{"stream":{"disks":["a"]}}"#;
    let ask = || {
        let mut client = UnixStream::connect(directory.socket()).unwrap();
        let length = body.len();
        let head = format!("POST /v1/vms/web/snapshots HTTP/1.1\r\nContent-Length: {length}");
        write!(client, "{head}\r\n\r\n{body}").unwrap();
        client
    };
    for (outcome, is_kept) in [(SavingState::Writing, true), (SavingState::Done, false)] {
        let mut client = ask();
        server.serve(service);
        service.saving = outcome;
        server.serve(service);
        assert_eq!(server.files().count(), if is_kept { 2 } else { 1 });
        if is_kept {
            // The client may disconnect before the end.
            drop(client);
            server.serve(service);
            assert_eq!(service.saving, SavingState::Idle);
            continue;
        }
        // The end of the snapshot closes the connection.
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        let (head, stream) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 "), "{answer}");
        assert!(
            head.contains("application/vnd.kiln.snapshot-stream"),
            "{answer}"
        );
        assert_eq!(stream, "stream of {\"a\"}");
    }
}

#[test]
fn missing_and_unexpected_files_are_errors() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let file = fs::File::create(directory.0.join("file")).unwrap();
    let file = file.as_fd();
    for (positions, count, pointer) in [
        ([0, 1], 0, "/state/fd"),
        ([0, 1], 1, "/memory/fd"),
        ([1, 1], 2, "/memory/fd"),
        ([0, usize::MAX], 2, "/memory/fd"),
    ] {
        let files = [file; 2];
        let mut client = ask_for_snapshot(&directory.socket(), positions, &files[..count]);
        let answer = receive(&mut server, &mut client, 1);
        assert!(answer.starts_with("HTTP/1.1 422 "), "{answer}");
        assert!(answer.contains(pointer), "{answer}");
    }
    // An operation without files refuses them.
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    send_with_files(&client, LIST.as_bytes(), &[file]).unwrap();
    let answer = receive(&mut server, &mut client, 1);
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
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

#[test]
fn an_event_stream_ends_with_the_vm() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let mut follower = Follower::new(&directory, "");
    server.serve(service);
    assert!(!follower.read());
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n";
    assert!(follower.received.starts_with(head), "{}", follower.received);
    assert!(!follower.received.contains("Content-Length"));
    assert_eq!(follower.types(), ["created"]);

    // The events that another client causes are sent in the same iteration.
    let mut other = UnixStream::connect(directory.socket()).unwrap();
    for request in ["POST /v1/vms/web/start", "DELETE /v1/vms/web"] {
        let request = format!("{request} HTTP/1.1\r\n\r\n");
        other.write_all(request.as_bytes()).unwrap();
    }
    server.serve(service);
    assert!(follower.read(), "the stream continues after the deletion");
    assert_eq!(follower.types(), ["created", "started", "stopped"]);
    let last = follower.received.lines().rfind(|line| !line.is_empty());
    let stop = r#""type":"stopped","stop":{"reason":"killed"}}"#;
    assert!(last.unwrap().ends_with(stop), "{last:?}");
    let id = format!("\nid: {}\n", follower.events()[2].0);
    assert!(follower.received.contains(&id));
}

#[test]
fn a_reconnected_client_receives_the_missed_events() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let mut first = Follower::new(&directory, "");
    server.serve(service);
    first.read();
    let last_id = first.events()[0].0;
    drop(first);
    service.act("web", crate::Action::Start).unwrap();
    server.serve(service);
    // The VM and its clients are gone.
    assert_eq!(server.files().count(), 1);
    let mut second = Follower::new(&directory, &format!("last-event-id: {last_id}\r\n"));
    let mut wrong = Follower::new(&directory, "Last-Event-ID: one\r\n");
    server.serve(service);
    second.read();
    assert_eq!(second.types(), ["started"]);
    wrong.read();
    assert!(
        wrong.received.starts_with("HTTP/1.1 400 "),
        "{}",
        wrong.received
    );
}

#[test]
fn a_slow_event_client_does_not_block_the_server() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let mut follower = Follower::new(&directory, "");
    // The output exceeds the capacity of the socket.
    for _ in 0..20_000 {
        service.act("web", crate::Action::Pause).unwrap();
        server.serve(service);
    }
    assert!(!server.has_output());
    let mut other = UnixStream::connect(directory.socket()).unwrap();
    other.write_all(LIST.as_bytes()).unwrap();
    server.serve(service);
    let mut bytes = [0; 15];
    other.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"HTTP/1.1 200 OK");
    // The client learns that events were discarded.
    service.delete("web").unwrap();
    while !follower.read() {
        server.serve(service);
    }
    let types = follower.types();
    assert_eq!(types.iter().filter(|kind| *kind == "missed").count(), 1);
    assert_eq!(types.last().unwrap(), "stopped");
    assert!(follower.events().is_sorted_by(|one, next| one.0 < next.0));
}
