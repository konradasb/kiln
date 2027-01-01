//! Tests of the event streams.

use super::*;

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

    // A client that has received all events learns that the VM no longer exists.
    let last_id = |index: usize| format!("Last-Event-ID: {}\r\n", follower.events()[index].0);
    let mut late = Follower::new(&directory, &last_id(1));
    let mut complete = Follower::new(&directory, &last_id(2));
    server.serve(service);
    assert!(late.read());
    assert_eq!(late.types(), ["stopped"]);
    complete.read();
    let response = &complete.received;
    assert!(response.starts_with("HTTP/1.1 404 "), "{response}");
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
