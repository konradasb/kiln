//! Tests with clients that are slow, silent, numerous or faster than the server.

use std::io::pipe;
use std::thread;

use rustix::event::Timespec;

use super::*;

/// The time limit for clients in the tests, while there are many connections.
const SHORT_PATIENCE: Duration = Duration::from_millis(50);

/// A time after which a test fails, because the server would wait forever.
const LIMIT: Duration = Duration::from_secs(20);

const STOP: &str = "POST /v1/vms/web/stop HTTP/1.1\r\nConnection: close\r\n\r\n";

/// Serves like the control thread of a VM process, which sleeps until an event of a file or until
/// the time of the server. Returns once `is_enough` returns true.
fn serve_until(
    server: &mut Server,
    service: &mut SimulatedService,
    mut is_enough: impl FnMut(&Server) -> bool,
) {
    let begin = Instant::now();
    while !is_enough(server) {
        assert!(begin.elapsed() < LIMIT, "the server waits for an event");
        let timeout = server.time_to_repetition().unwrap_or(LIMIT).min(LIMIT);
        let mut files: Vec<_> = server.files().collect();
        poll(&mut files, Some(&Timespec::try_from(timeout).unwrap())).unwrap();
        drop(files);
        server.serve(service);
    }
}

/// Appends the available bytes to `received`. Returns whether the connection has ended.
fn read_available(client: &mut UnixStream, received: &mut Vec<u8>) -> bool {
    client.set_nonblocking(true).unwrap();
    match client.read_to_end(received) {
        Ok(_) => true,
        Err(error) => error.kind() != ErrorKind::WouldBlock,
    }
}

/// Serves until the client has received everything. Returns the text.
fn receive_all(
    server: &mut Server,
    service: &mut SimulatedService,
    client: &mut UnixStream,
) -> String {
    let mut received = Vec::new();
    serve_until(server, service, |_| read_available(client, &mut received));
    String::from_utf8(received).unwrap()
}

/// Connects clients that each send `request`, as many as the server accepts.
fn connect_all(
    directory: &Directory,
    server: &mut Server,
    service: &mut SimulatedService,
    request: &str,
) -> Vec<UnixStream> {
    let clients = (0..MAX_CONNECTIONS).map(|_| {
        let client = connect(directory, request);
        server.serve(service);
        client
    });
    clients.collect()
}

/// Connects a client that sends these bytes.
fn connect(directory: &Directory, bytes: &str) -> UnixStream {
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    client.write_all(bytes.as_bytes()).unwrap();
    client
}

/// Returns a server whose clients have a short time limit.
fn impatient_server(directory: &Directory) -> Server {
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    server.patience = SHORT_PATIENCE;
    server
}

#[test]
fn clients_without_a_complete_request_do_not_keep_all_places() {
    for beginning in ["", "GET /v1/vms HTTP/1.1\r\n"] {
        let directory = Directory::new();
        let mut server = impatient_server(&directory);
        let service = &mut service_with_vm();
        let clients = connect_all(&directory, &mut server, service, beginning);
        let mut last = connect(&directory, STOP);
        let answer = receive_all(&mut server, service, &mut last);
        assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
        // The remaining clients have no time limit, and do not wake the caller.
        let is_calm = |server: &Server| server.time_to_repetition().is_none();
        serve_until(&mut server, service, is_calm);
        assert_eq!(server.connections.len(), MAX_UNLIMITED);

        let answers = clients.into_iter().map(|mut client| {
            let mut received = Vec::new();
            read_available(&mut client, &mut received);
            String::from_utf8(received).unwrap()
        });
        let answers: Vec<_> = answers.filter(|answer| !answer.is_empty()).collect();
        // A client that has sent nothing would not expect a response.
        let refused = MAX_CONNECTIONS - MAX_UNLIMITED;
        assert_eq!(
            answers.len(),
            if beginning.is_empty() { 0 } else { refused }
        );
        for answer in answers {
            assert!(answer.starts_with("HTTP/1.1 503 "), "{answer}");
            assert!(answer.contains("KILN-E0104"), "{answer}");
        }
    }
}

#[test]
fn a_client_that_sends_single_bytes_does_not_gain_time() {
    let directory = Directory::new();
    let mut server = impatient_server(&directory);
    let service = &mut service_with_vm();
    let mut clients = connect_all(&directory, &mut server, service, "G");
    let begin = Instant::now();
    serve_until(&mut server, service, |server| {
        for client in &mut clients {
            // This fails after the end of the connection.
            let _ = client.write(b"E");
        }
        thread::sleep(Duration::from_millis(1));
        server.connections.len() == MAX_UNLIMITED
    });
    // The server refuses these requests for their size only after 16 s.
    assert!(begin.elapsed() < LIMIT / 4);
}

#[test]
fn clients_that_read_nothing_do_not_keep_all_places() {
    let directory = Directory::new();
    let mut server = impatient_server(&directory);
    let service = &mut service_with_vm();
    // The responses exceed the capacity of the socket.
    let requests = "GET /v1/openapi.json HTTP/1.1\r\n\r\n".repeat(20);
    let clients = connect_all(&directory, &mut server, service, &requests);
    let mut last = connect(&directory, STOP);
    let answer = receive_all(&mut server, service, &mut last);
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    drop(clients);
}

#[test]
fn a_few_slow_clients_have_no_time_limit() {
    let directory = Directory::new();
    let mut server = impatient_server(&directory);
    server.patience = Duration::ZERO;
    let service = &mut service_with_vm();
    let mut clients: Vec<_> = (0..MAX_UNLIMITED)
        .map(|_| connect(&directory, "GET /v1/vms HTTP/1.1\r\n"))
        .collect();
    while server.connections.len() < MAX_UNLIMITED {
        server.serve(service);
    }
    thread::sleep(Duration::from_millis(1));
    server.serve(service);
    assert_eq!(server.time_to_repetition(), None);
    for client in &mut clients {
        client.write_all(b"Connection: close\r\n\r\n").unwrap();
        let answer = receive_all(&mut server, service, client);
        assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    }
}

#[test]
fn a_client_with_many_requests_does_not_occupy_the_thread() {
    const COUNT: usize = 100;
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let mut client = connect(&directory, &LIST.repeat(COUNT));
    server.serve(service);
    let mut received = Vec::new();
    let count = |received: &[u8]| {
        let received = str::from_utf8(received).unwrap();
        received.matches("HTTP/1.1 200 ").count()
    };
    read_available(&mut client, &mut received);
    let first = count(&received);
    assert!((1..10).contains(&first), "{first} responses in one turn");
    // The rest needs no further event.
    assert_eq!(server.time_to_repetition(), Some(Duration::ZERO));
    serve_until(&mut server, service, |_| {
        read_available(&mut client, &mut received);
        count(&received) == COUNT
    });
    assert_eq!(server.time_to_repetition(), None);
}

#[test]
fn clients_take_turns_when_the_time_is_short() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    server.turn_time = Duration::ZERO;
    let service = &mut service_with_vm();
    let request = |clients: &mut [UnixStream]| {
        for client in clients {
            client.write_all(LIST.as_bytes()).unwrap();
        }
    };
    let count_answered = |clients: &mut [UnixStream]| {
        let answered = clients.iter_mut().filter_map(|client| {
            let mut received = Vec::new();
            read_available(client, &mut received);
            (!received.is_empty()).then_some(())
        });
        answered.count()
    };
    let mut clients = [(); 3].map(|()| UnixStream::connect(directory.socket()).unwrap());
    // First the new clients, then the same ones again.
    for _ in 0..2 {
        request(&mut clients);
        for _ in 0..clients.len() {
            server.serve(service);
            assert_eq!(count_answered(&mut clients), 1);
        }
    }
}

#[test]
fn event_streams_leave_places_for_other_requests() {
    let directory = Directory::new();
    let mut server = impatient_server(&directory);
    let service = &mut service_with_vm();
    let request = "GET /v1/vms/web/events HTTP/1.1\r\n\r\n";
    let mut followers = connect_all(&directory, &mut server, service, request);
    let mut statuses = followers.iter_mut().map(|client| {
        let mut status = [0; 12];
        client.read_exact(&mut status).unwrap();
        status
    });
    assert!((0..MAX_FOLLOWERS).all(|_| statuses.next() == Some(*b"HTTP/1.1 200")));
    assert!(statuses.all(|status| status == *b"HTTP/1.1 503"));
    let mut last = connect(&directory, STOP);
    let answer = receive_all(&mut server, service, &mut last);
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    // The event streams have no time limit.
    thread::sleep(SHORT_PATIENCE);
    server.serve(service);
    assert_eq!(server.connections.len(), MAX_FOLLOWERS);
}

#[test]
fn a_stalled_event_stream_makes_room_for_another() {
    let directory = Directory::new();
    let mut server = impatient_server(&directory);
    let service = &mut service_with_vm();
    let request = "GET /v1/vms/web/events HTTP/1.1\r\n\r\n";
    let _stalled: Vec<_> = (0..MAX_FOLLOWERS)
        .map(|_| connect(&directory, request))
        .collect();
    while server.connections.len() < MAX_FOLLOWERS {
        server.serve(service);
    }
    let accepts_events = |server: &Server| server.connections.iter().any(Connection::is_following);
    while accepts_events(&server) {
        service.act("web", crate::Action::Pause).unwrap();
        server.serve(service);
    }
    let mut follower = connect(&directory, request);
    let mut received = Vec::new();
    serve_until(&mut server, service, |_| {
        read_available(&mut follower, &mut received);
        !received.is_empty()
    });
    assert!(received.starts_with(b"HTTP/1.1 200 "));
    serve_until(&mut server, service, |server| {
        server.connections.len() == MAX_UNLIMITED
    });
    // The client that reads is still there.
    assert!(server.connections.iter().any(Connection::is_following));
}

#[test]
fn postponed_requests_leave_places_for_other_requests() {
    let directory = Directory::new();
    let mut server = impatient_server(&directory);
    let service = &mut service_with_vm();
    service.act("web", crate::Action::Start).unwrap();
    service.checks_until_pause = u32::MAX;
    let request = "POST /v1/vms/web/pause HTTP/1.1\r\nConnection: close\r\n\r\n";
    let mut clients = connect_all(&directory, &mut server, service, request);
    assert_eq!(server.connections.len(), MAX_POSTPONED);
    let mut last = connect(&directory, STOP);
    let answer = receive_all(&mut server, service, &mut last);
    assert!(answer.contains(r#""state":"stopped""#), "{answer}");

    service.checks_until_pause = 0;
    let statuses = clients.iter_mut().map(|client| {
        let answer = receive_all(&mut server, service, client);
        answer.get(..12).unwrap().to_owned()
    });
    let statuses: Vec<_> = statuses.collect();
    let (postponed, refused) = statuses.split_at(MAX_POSTPONED);
    assert!(postponed.iter().all(|status| status == "HTTP/1.1 200"));
    assert!(refused.iter().all(|status| status == "HTTP/1.1 503"));
}

#[test]
fn a_client_learns_why_its_large_request_was_refused() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    // Many HTTP clients read nothing before they have sent the whole request.
    let sending = thread::spawn(move || {
        let body = vec![b' '; 3 << 20];
        let head = format!(
            "POST /v1/vms HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        client.write_all(head.as_bytes()).unwrap();
        client.write_all(&body).unwrap();
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        answer
    });
    serve_until(&mut server, service, |_| sending.is_finished());
    let answer = sending.join().unwrap();
    assert!(answer.starts_with("HTTP/1.1 413 "), "{answer}");
}

#[test]
fn a_refused_client_does_not_keep_its_connection() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let mut client = connect(&directory, "HELLO\r\n\r\n");
    server.serve(service);
    assert_eq!(server.connections.len(), 1);
    // The client sends more, but never closes the connection.
    serve_until(&mut server, service, |server| {
        let _ = client.write(b"HELLO");
        server.connections.is_empty()
    });
    assert_eq!(server.time_to_repetition(), None);
}

#[test]
fn the_files_of_an_interrupted_request_are_closed() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let client = UnixStream::connect(directory.socket()).unwrap();
    let (mut reader, writer) = pipe().unwrap();
    let request = b"POST /v1/vms/web/snapshots HTTP/1.1\r\nContent-Length: 100\r\n\r\n{";
    send_with_files(&client, request, &[writer.as_fd()]).unwrap();
    drop(writer);
    server.serve(service);
    assert_eq!(server.connections.len(), 1);
    drop(client);
    server.serve(service);
    assert!(server.connections.is_empty());
    // The pipe has no writer any more.
    assert_eq!(reader.read(&mut [0]).unwrap(), 0);
}
