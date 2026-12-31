//! Tests of the two requests of a migration.

use super::*;

/// Sends a request to receive a VM with these headers and this body. Returns the response, and what
/// follows it.
fn ask_to_receive(service: &mut SimulatedService, headers: &str, body: &str) -> String {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    let length = body.len();
    let request =
        format!("POST /v1/migrations HTTP/1.1\r\n{headers}Content-Length: {length}\r\n\r\n{body}");
    client.write_all(request.as_bytes()).unwrap();
    server.serve(service);
    client.set_nonblocking(true).unwrap();
    let mut answer = Vec::new();
    // This fails if the connection is still open.
    let _ = client.read_to_end(&mut answer);
    String::from_utf8(answer).unwrap()
}

const UPGRADE: &str = "Connection: upgrade\r\nUpgrade: kiln-migration\r\n";

#[test]
fn a_process_without_a_vm_receives_one() {
    let service = &mut SimulatedService::default();
    let answer = ask_to_receive(service, UPGRADE, r#"{"overrides":{"name":"web"}}"#);
    let expected = "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\n\
                    Upgrade: kiln-migration\r\n\r\n";
    assert_eq!(answer, expected);
    assert_eq!(service.vms()[0].name, "web");
    let answer = ask_to_receive(service, UPGRADE, "");
    assert!(answer.starts_with("HTTP/1.1 409 "), "{answer}");
}

#[test]
fn an_invalid_request_keeps_the_protocol() {
    let service = &mut SimulatedService::default();
    let relative = r#"{"overrides":{"vsock":{"socket":"web.vsock"}}}"#;
    let descriptor = r#"{"overrides":{"vsock":{"socket":"/dev/fd/5"}}}"#;
    for (headers, body, expected) in [
        ("", "{}", "426"),
        (UPGRADE, r#"{"name":"web"}"#, "422"),
        (UPGRADE, relative, "/overrides/vsock/socket"),
        (UPGRADE, descriptor, "KILN-E0416"),
    ] {
        let answer = ask_to_receive(service, headers, body);
        assert!(answer.contains(expected), "{answer}");
        assert!(!answer.contains("HTTP/1.1 101 "), "{answer}");
    }
    assert_eq!(service.vms().len(), 0);
}

#[test]
fn a_migrated_vm_is_the_response() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    for (body, count, expected) in [
        (r#"{"connection":{"fd":0}}"#, 0, "/connection/fd"),
        (
            r#"{"connection":{"fd":0},"max_pause_ms":0}"#,
            1,
            "HTTP/1.1 422 ",
        ),
        (r#"{"connection":{"fd":0}}"#, 1, "300ms"),
        (r#"{"connection":{"fd":0},"max_pause_ms":50}"#, 1, "50ms"),
        (
            r#"{"connection":{"fd":0},"copy_overlays":["root","data","root"]}"#,
            1,
            "300ms data root",
        ),
    ] {
        let (connection, mut destination) = UnixStream::pair().unwrap();
        let client = UnixStream::connect(directory.socket()).unwrap();
        let length = body.len();
        let request = format!(
            "POST /v1/vms/web/migrations HTTP/1.1\r\nConnection: close\r\n\
             Content-Length: {length}\r\n\r\n{body}"
        );
        let files = vec![connection.as_fd(); count];
        send_with_files(&client, request.as_bytes(), &files).unwrap();
        drop(connection);
        let answer = answer_to(&mut server, service, client);
        let mut sent = String::new();
        destination.read_to_string(&mut sent).unwrap();
        assert!(
            answer.contains(expected) || sent == expected,
            "{answer}{sent}"
        );
        let is_migrated = answer.starts_with("HTTP/1.1 200 ") && answer.contains("stopped");
        assert_eq!(is_migrated, !sent.is_empty(), "{answer}");
    }
}

/// Serves until the connection ends, and returns the response.
fn answer_to(
    server: &mut Server,
    service: &mut SimulatedService,
    mut client: UnixStream,
) -> String {
    client.set_nonblocking(true).unwrap();
    let mut answer = Vec::new();
    while client.read_to_end(&mut answer).is_err() {
        server.serve(service);
    }
    String::from_utf8(answer).unwrap()
}

/// Sends a request for a migration. Returns the connection, and the destination's end of the other.
fn ask_to_migrate(directory: &Directory) -> (UnixStream, UnixStream) {
    let client = UnixStream::connect(directory.socket()).unwrap();
    let (connection, destination) = UnixStream::pair().unwrap();
    let body = r#"{"connection":{"fd":0}}"#;
    let length = body.len();
    let request = format!(
        "POST /v1/vms/web/migrations HTTP/1.1\r\nConnection: close\r\n\
         Content-Length: {length}\r\n\r\n{body}"
    );
    send_with_files(&client, request.as_bytes(), &[connection.as_fd()]).unwrap();
    (client, destination)
}

#[test]
fn a_client_learns_whether_its_cancellation_was_in_time() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    for (state, expected) in [
        (SavingState::Writing, "HTTP/1.1 422 "),
        (SavingState::Released, "HTTP/1.1 200 "),
    ] {
        let service = &mut service_with_vm();
        service.migrating = Some(state);
        let (client, _destination) = ask_to_migrate(&directory);
        server.serve(service);
        assert_eq!(service.saving, state);
        client.shutdown(Shutdown::Write).unwrap();
        server.serve(service);
        if state == SavingState::Released {
            assert_eq!(service.saving, SavingState::Released);
            assert!(server.time_to_repetition().is_some());
            service.saving = SavingState::Done;
        }
        let answer = answer_to(&mut server, service, client);
        assert!(answer.starts_with(expected), "{answer}");
        assert_eq!(service.saving, SavingState::Idle);
    }
}

#[test]
fn the_outcome_of_an_abandoned_handover_is_taken() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    service.migrating = Some(SavingState::Released);
    let (client, _destination) = ask_to_migrate(&directory);
    server.serve(service);
    drop(client);
    server.serve(service);
    assert_eq!(service.saving, SavingState::Released);
    // The closed connection does not wake the server again and again.
    assert_eq!(server.files().count(), 1);
    assert!(server.time_to_repetition().is_some());
    service.saving = SavingState::Done;
    server.serve(service);
    assert_eq!(service.saving, SavingState::Idle);
    assert!(server.time_to_repetition().is_none());
}
