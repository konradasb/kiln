//! Tests of requests that are postponed until the guest is paused.

use super::*;

/// The number of calls of [`Server::serve`] until the simulated guest is paused.
const CHECKS: u32 = 3;

/// Sends a request without a body for the VM `web`.
fn send(directory: &Directory, method_and_path: &str) -> UnixStream {
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    client.set_nonblocking(true).unwrap();
    let request = format!("{method_and_path} HTTP/1.1\r\nConnection: close\r\n\r\n");
    client.write_all(request.as_bytes()).unwrap();
    client
}

/// Returns the bytes that a client has received.
fn received(client: &mut UnixStream) -> String {
    let mut bytes = Vec::new();
    // This fails if the connection is still open.
    let _ = client.read_to_end(&mut bytes);
    String::from_utf8(bytes).unwrap()
}

/// Returns a service whose guest cannot be paused at once.
fn service_with_slow_guest() -> SimulatedService {
    let mut service = service_with_vm();
    service.act("web", crate::Action::Start).unwrap();
    service.checks_until_pause = CHECKS;
    service
}

#[test]
fn other_requests_are_answered_during_a_slow_pause() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_slow_guest();
    let mut pausing = send(&directory, "POST /v1/vms/web/pause");
    server.serve(service);
    for _ in 1..CHECKS {
        assert_eq!(received(&mut pausing), "");
        assert!(server.has_output());
        // Only the listening socket is polled, even if the client has sent more.
        assert_eq!(server.files().count(), 1);
        let mut other = send(&directory, "GET /v1/vms/web");
        server.serve(service);
        let answer = received(&mut other);
        assert!(answer.contains(r#""state":"running""#), "{answer}");
    }
    server.serve(service);
    let answer = received(&mut pausing);
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    assert!(answer.contains(r#""state":"paused""#), "{answer}");
    assert!(!service.is_pausing);
    assert!(!server.has_output());
}

#[test]
fn a_vm_can_be_stopped_during_a_slow_pause() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_slow_guest();
    let mut pausing = send(&directory, "POST /v1/vms/web/pause");
    server.serve(service);
    let mut stopping = send(&directory, "POST /v1/vms/web/stop");
    server.serve(service);
    let answer = received(&mut stopping);
    assert!(answer.contains(r#""state":"stopped""#), "{answer}");
    // No other event leads to the repetition.
    assert!(server.time_to_repetition().is_some());
    // The first request still gets a response. The simulated service pauses even a stopped VM.
    while server.has_output() {
        server.serve(service);
    }
    assert_eq!(server.time_to_repetition(), None);
    let answer = received(&mut pausing);
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
}

#[test]
fn a_postponed_request_is_executed_once_with_its_files() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_slow_guest();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    let body = r#"{"disk":{"path":"/data.img"},"image":{"fd":0}}"#;
    let request = format!(
        "PUT /v1/vms/web/disks/data HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let file = fs::File::open("/dev/null").unwrap();
    send_with_files(&client, request.as_bytes(), &[file.as_fd()]).unwrap();
    // The next request waits for its predecessor.
    client.write_all(LIST.as_bytes()).unwrap();
    client.set_nonblocking(true).unwrap();
    for _ in 0..CHECKS {
        server.serve(service);
        assert_eq!(received(&mut client), "");
    }
    server.serve(service);
    let answers = received(&mut client);
    assert_eq!(answers.matches("HTTP/1.1 201 ").count(), 1, "{answers}");
    assert_eq!(answers.matches("HTTP/1.1 200 ").count(), 1, "{answers}");
}

#[test]
fn an_invalid_request_lets_the_guest_continue() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_slow_guest();
    let mut client = send(&directory, "POST /v1/vms/web/forks");
    for _ in 0..CHECKS {
        server.serve(service);
        assert!(service.is_pausing);
    }
    server.serve(service);
    let answer = received(&mut client);
    assert!(answer.starts_with("HTTP/1.1 422 "), "{answer}");
    assert!(!service.is_pausing);
}

#[test]
fn a_request_is_executed_after_its_client_has_left() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_slow_guest();
    drop(send(&directory, "POST /v1/vms/web/pause"));
    for _ in 0..=CHECKS {
        server.serve(service);
    }
    assert_eq!(service.vms()[0].state, crate::VmState::Paused);
    assert!(!service.is_pausing);
    assert!(!server.has_output());
}
