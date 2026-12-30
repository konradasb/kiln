//! Tests with a process that a guest has compromised, or that no longer responds.

use super::*;

/// The time limit of a request that must not need it.
const PATIENCE: Duration = Duration::from_secs(10);

/// Answers one connection after another with these responses. Each stays open until the client
/// closes it. Returns a client for the server.
fn answer_with(answers: Vec<String>) -> (Client, JoinHandle<()>) {
    let socket = socket();
    let listener = UnixListener::bind(&socket).unwrap();
    let path = socket.clone();
    let thread = thread::spawn(move || {
        for answer in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            assert_ne!(stream.read(&mut request).unwrap(), 0);
            stream.write_all(answer.as_bytes()).unwrap();
            // A client that has not read everything resets the connection.
            let _ = stream.read(&mut request);
        }
        fs::remove_file(path).unwrap();
    });
    (Client::new(socket).with_timeout(PATIENCE), thread)
}

#[test]
fn a_wait_for_a_removal_ends_without_a_response() {
    let (client, server) = answer_with(vec![String::new()]);
    let started = Instant::now();
    let waited = client.wait_for_removal("web", "disk0", Duration::from_millis(1));
    assert!(matches!(waited, Err(Error::TimedOut)), "{waited:?}");
    assert!(started.elapsed() < PATIENCE);
    server.join().unwrap();
}

#[test]
fn an_unexpected_kind_of_response_is_refused() {
    const EVENTS: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
    const UPGRADE: &str = "HTTP/1.1 101 X\r\nConnection: Upgrade\r\nUpgrade: x\r\n\r\n";
    let answers = [UPGRADE, EVENTS, UPGRADE, EVENTS];
    let (client, server) = answer_with(answers.map(ToOwned::to_owned).into());
    let errors = [
        client.vm("web").unwrap_err(),
        client.vm("web").unwrap_err(),
        client.events("web", None).unwrap_err(),
        client.console("web").unwrap_err(),
    ];
    for error in errors {
        assert!(matches!(error, Error::InvalidResponse(_)), "{error}");
    }
    server.join().unwrap();
}
