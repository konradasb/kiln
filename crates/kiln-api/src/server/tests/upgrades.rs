//! Tests of connections that change their protocol: the console, the debugger and vsock.

use super::*;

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
