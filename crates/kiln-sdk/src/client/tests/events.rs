//! Tests of the event stream.

use super::*;

#[test]
fn events_end_with_the_vm() {
    let served = Served::start();
    let client = &served.client;
    let error = client.events("web", None).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
    client.create(&request("/vmlinux")).unwrap();
    let mut events = client.events("web", None).unwrap();
    let first = events.next().unwrap().unwrap();
    assert_eq!(first.change, Change::Created);
    client.start("web").unwrap();
    assert_eq!(events.next().unwrap().unwrap().change, Change::Started);
    let mut later = client.events("web", Some(first.id)).unwrap();
    assert_eq!(later.next().unwrap().unwrap().change, Change::Started);
    client.delete("web").unwrap();
    let last = events.next().unwrap().unwrap().change;
    assert!(matches!(last, Change::Stopped { .. }), "{last:?}");
    assert!(events.next().is_none());
}

/// The response of an event stream without its events.
const STREAM: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";

/// Returns an event.
fn event(id: u64, change: &str) -> String {
    format!("id: {id}\ndata: {{\"id\":{id},\"time\":\"t\",\"type\":\"{change}\"}}\n\n")
}

/// Returns the response with this problem.
fn refusal(code: ErrorCode) -> String {
    let problem = serde_json::to_string(&Problem::new(code, "refused".to_owned())).unwrap();
    let length = problem.len();
    format!("HTTP/1.1 503 X\r\nContent-Length: {length}\r\n\r\n{problem}")
}

/// Answers one connection after another with these responses and closes it. The process then ends.
/// Returns a client, and the number in `Last-Event-ID` of each request.
fn answer_and_close(answers: Vec<String>) -> (Client, JoinHandle<Vec<Option<u64>>>) {
    let socket = socket();
    let listener = UnixListener::bind(&socket).unwrap();
    let path = socket.clone();
    let thread = thread::spawn(move || {
        let answer = |answer: String| {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = vec![0; 4096];
            let count = stream.read(&mut request).unwrap();
            // The write fails if the client has already stopped reading.
            let _ = stream.write_all(answer.as_bytes());
            let request = String::from_utf8_lossy(&request[..count]).into_owned();
            let mut lines = request.lines();
            let number = lines.find_map(|line| line.strip_prefix("Last-Event-ID: "));
            number.map(|number| number.parse().unwrap())
        };
        let numbers = answers.into_iter().map(answer).collect();
        fs::remove_file(path).unwrap();
        numbers
    });
    (Client::new(socket).with_timeout(LONG), thread)
}

#[test]
fn unknown_events_are_accepted_and_invalid_ones_refused() {
    let known = r#"{"id":1,"time":"t","type":"paused"}"#;
    let new = r#"{"id":2,"time":"t","type":"on-fire","where":"cpu"}"#;
    let events = format!(": hello\nretry: 5\n\nid: 1\ndata: {known}\n\ndata:{new}\n\ndata: {{");
    let (client, server) = answer_and_close(vec![format!("{STREAM}{events}")]);
    let events: Result<Vec<_>, _> = client.events("web", None).unwrap().collect();
    let events = events.unwrap().into_iter();
    let changes: Vec<_> = events.map(|event| event.change).collect();
    assert_eq!(changes, [Change::Paused, Change::Unknown]);
    server.join().unwrap();
    for nonsense in ["data: {}\n\n".to_owned(), "x".repeat(2 << 20)] {
        let (client, server) = answer_and_close(vec![format!("{STREAM}{nonsense}")]);
        let mut events = client.events("web", None).unwrap();
        let first = events.next().unwrap();
        assert!(matches!(first, Err(Error::InvalidResponse(_))), "{first:?}");
        assert!(events.next().is_none());
        drop(events);
        server.join().unwrap();
    }
}

#[test]
fn events_continue_after_the_last_one_on_another_connection() {
    let (client, server) = answer_and_close(vec![
        format!("{STREAM}{}", event(5, "started")),
        refusal(ErrorCode::HostExhausted),
        // The response of a gateway without a connection to the VM.
        "HTTP/1.1 502 X\r\nContent-Length: 0\r\n\r\n".to_owned(),
        String::new(),
        format!("{STREAM}{}data: {{\"id\":7", event(6, "paused")),
        format!("{STREAM}{}", event(7, "resumed")),
    ]);
    let events = client.events("web", Some(4)).unwrap();
    let numbers: Result<Vec<_>, _> = events.map(|event| event.map(|event| event.id)).collect();
    assert_eq!(numbers.unwrap(), [5, 6, 7]);
    let requested = server.join().unwrap();
    assert_eq!(requested, [4, 5, 5, 5, 5, 6].map(Some));
}

#[test]
fn a_full_server_is_asked_again_for_a_limited_time() {
    let full = || refusal(ErrorCode::HostExhausted);
    let (client, server) =
        answer_and_close(vec![full(), format!("{STREAM}{}", event(1, "paused"))]);
    let mut events = client.events("web", None).unwrap();
    assert_eq!(events.next().unwrap().unwrap().id, 1);
    server.join().unwrap();
    assert!(events.next().is_none());

    let (client, server) = answer_and_close(vec![full(); 5]);
    let error = client.events("web", None).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::HostExhausted));
    server.join().unwrap();

    // The time limit of the client includes all attempts.
    let (client, server) = answer_and_close(vec![full()]);
    let client = client.with_timeout(Duration::from_millis(50));
    let error = client.events("web", None).unwrap_err();
    assert!(matches!(error, Error::TimedOut), "{error}");
    server.join().unwrap();
}

#[test]
fn a_lasting_failure_is_the_last_item_of_the_events() {
    let mut answers = vec![refusal(ErrorCode::HostExhausted); 6];
    answers[0] = format!("{STREAM}{}", event(1, "paused"));
    let (client, server) = answer_and_close(answers);
    let mut events = client.events("web", None).unwrap();
    events.next().unwrap().unwrap();
    let error = events.next().unwrap().unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::HostExhausted));
    assert!(events.next().is_none());
    server.join().unwrap();
}

#[test]
fn a_cancellation_ends_the_pause_before_the_next_attempt() {
    let (client, server) = answer_and_close(vec![format!("{STREAM}{}", event(1, "paused"))]);
    let (cancellation, trigger) = io::pipe().unwrap();
    let client = client.with_cancellation(cancellation);
    let mut events = client.events("web", None).unwrap();
    events.next().unwrap().unwrap();
    drop(trigger);
    let error = events.next().unwrap().unwrap_err();
    assert!(matches!(error, Error::Cancelled), "{error}");
    server.join().unwrap();
}
