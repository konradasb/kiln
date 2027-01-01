use std::ffi::CStr;
use std::fs::File;
use std::io::{Read, Write, pipe};

use kiln_test_process::in_own_process;
use kiln_unix_socket::send_with_files;

use super::*;

mod arbitrary_messages;
mod unresponsive_storage;

/// Returns a server with one client, and the socket of the client.
fn server() -> (Server, UnixStream) {
    server_with_limit(1024)
}

/// Returns a server that divides this number of open files, with one client, and the socket of the
/// client.
fn server_with_limit(limit: usize) -> (Server, UnixStream) {
    let (client, socket) = UnixStream::pair().unwrap();
    let server = Server::new(
        socket.into(),
        SharedOpenFiles::new(limit),
        SocketTypes::Messages,
    );
    (server, client)
}

/// Receives all messages.
fn receive_all(server: &mut Server) {
    while server.has_message().unwrap() {
        server.receive_messages(None).unwrap();
    }
}

/// Returns whether the server keeps a request of this client with `count` files.
fn is_served(server: &mut Server, client: &UnixStream, count: usize) -> bool {
    let token = u64::MAX;
    let message = Message::Ring { token, size: 8 }.to_bytes();
    let file = File::open("/dev/null").unwrap();
    // The server has closed a refused connection.
    send_with_files(client, &message, &vec![file.as_fd(); count + 1]).is_ok()
        && server.request_of(token).unwrap().is_some()
}

/// Sends a message with one file.
fn send_file(client: &UnixStream, message: Message, file: impl AsFd) {
    send_with_files(client, &message.to_bytes(), &[file.as_fd()]).unwrap();
}

/// Sends a request for a ring.
fn request(client: &UnixStream, token: u64, size: u16) {
    let file = File::open("/dev/null").unwrap();
    send_file(client, Message::Ring { token, size }, file);
}

/// Connects another VM through an existing connection.
fn connect(client: &UnixStream) -> UnixStream {
    let (new, socket) = UnixStream::pair().unwrap();
    send_file(client, Message::Connection, socket);
    new
}

#[test]
fn messages_survive_their_conversion() {
    let ring = Message::Ring {
        token: 0x0102_0304_0506_0708,
        size: 0x090a,
    };
    let name = SocketName::new("disks.sock".as_ref()).unwrap();
    let (socket, stream) = (Message::Socket(name), Message::StreamSocket(name));
    for message in [Message::Listener, Message::Connection, ring, socket, stream] {
        assert_eq!(Message::from_bytes(&message.to_bytes()), Some(message));
    }
    assert_eq!(Message::from_bytes(&[5; MESSAGE_SIZE]), None);
}

#[test]
fn the_name_of_a_socket_cannot_leave_its_directory() {
    let longest = "x".repeat(SocketName::SIZE - 1);
    assert!(SocketName::new(longest.as_ref()).is_some());
    let too_long = "x".repeat(SocketName::SIZE);
    for name in ["", "/run/other.sock", "a/b", &too_long] {
        assert_eq!(SocketName::new(name.as_ref()), None, "{name}");
    }
}

#[test]
fn a_call_finds_its_request_among_unread_messages() {
    let (mut server, client) = server();
    assert!(server.request_of(1).unwrap().is_none());
    // Both messages of the parent precede the request of the child.
    let first = connect(&client);
    let second = connect(&client);
    request(&first, 1, 8);
    request(&second, 2, 16);
    assert_eq!(server.request_of(2).unwrap().unwrap().0.size, 16);
    assert_eq!(server.request_of(1).unwrap().unwrap().0.size, 8);
    assert!(server.request_of(1).unwrap().is_none());
    // The search for a request replaces an earlier one of the same VM.
    request(&first, 3, 8);
    request(&first, 4, 8);
    assert!(server.request_of(4).unwrap().is_some());
    assert!(server.request_of(3).unwrap().is_none());
}

/// The ring server of another test could keep the connection of the victim open for a moment.
#[test]
fn a_vm_cannot_affect_the_requests_of_others() {
    in_own_process(|| {
        let (mut server, client) = server();
        let victim = connect(&client);
        request(&victim, 1, 8);
        for token in 2..100 {
            request(&client, token, 16);
        }
        assert_eq!(server.request_of(1).unwrap().unwrap().0.size, 8);
        // An incomplete message ends only the connection of its sender.
        (&client).write_all(&[1]).unwrap();
        receive_all(&mut server);
        assert_eq!(server.clients.len(), 1);
        request(&victim, 1, 32);
        assert_eq!(server.request_of(1).unwrap().unwrap().0.size, 32);
        drop(victim);
        assert!(server.request_of(1).unwrap().is_none());
        assert!(server.clients.is_empty());
    });
}

#[test]
fn a_file_that_is_no_listener_does_not_end_the_server() {
    let (mut server, client) = server();
    let other = connect(&client);
    // This file is always readable, like a listener with a call.
    let file = || File::open("/dev/null").unwrap();
    send_file(&client, Message::Listener, file());
    receive_all(&mut server);
    assert!(server.listener.is_none());
    server.listener = Some(OwnedFd::from(file()).into());
    server.serve_once().unwrap();
    assert!(server.listener.is_none());
    assert!(is_served(&mut server, &other, 1));
}

#[test]
fn an_interrupted_poll_does_not_end_the_listener() {
    let (mut server, _client) = server();
    // `poll` reports `ERR` for this file, as for a listener after an interruption.
    let (_, writer) = pipe().unwrap();
    server.listener = Some(OwnedFd::from(writer).into());
    server.serve_once().unwrap();
    assert!(server.listener.is_some());
}

#[test]
fn the_server_ends_when_no_thread_has_the_filter() {
    let (mut server, client) = server();
    // The server then has both ends of this connection, so it cannot notice their end.
    send_file(&client, Message::Connection, &client);
    receive_all(&mut server);
    drop(client);
    assert!(!server.has_message().unwrap());
    assert_eq!(server.clients.len(), 2);
    // `poll` reports `HUP` for this file, as for a listener whose threads have ended.
    let (reader, writer) = pipe().unwrap();
    drop(writer);
    server.listener = Some(OwnedFd::from(reader).into());
    server.serve_once().unwrap();
    assert!(server.clients.is_empty());
}

#[test]
fn the_server_does_not_wait_for_a_message_that_has_disappeared() {
    let (mut server, client) = server();
    // The VM has received its message itself, after the server has noticed the message.
    server.receive_from(0);
    assert_eq!(server.clients.len(), 1);
    request(&client, 1, 8);
    assert!(server.request_of(1).unwrap().is_some());
}

#[test]
fn the_first_vm_can_use_almost_all_open_files() {
    let (mut server, client) = server_with_limit(100);
    let children: Vec<_> = (0..40).map(|_| connect(&client)).collect();
    receive_all(&mut server);
    // A quarter of a low limit is for connections, and the first VM has one too.
    let (accepted, refused) = children.split_at(24);
    assert!(
        refused
            .iter()
            .all(|child| !is_served(&mut server, child, 1))
    );
    // Other files remain for requests.
    assert!(
        accepted
            .iter()
            .all(|child| is_served(&mut server, child, 2))
    );
    assert!(is_served(&mut server, &client, 2));
}

#[test]
fn a_vm_cannot_use_up_the_connections_of_others() {
    let (mut server, client) = server_with_limit(100);
    let greedy = connect(&client);
    let sibling = connect(&client);
    receive_all(&mut server);
    // Each new connection introduces the next one, so that no client introduces many.
    let mut descendants = vec![greedy];
    for _ in 0..100 {
        let next = connect(descendants.last().unwrap());
        receive_all(&mut server);
        if !is_served(&mut server, &next, 1) {
            break;
        }
        descendants.push(next);
    }
    // Two connections belong to others. 11 of the 25 remain for them.
    assert_eq!(descendants.len(), 12);
    for parent in [&client, &sibling] {
        let child = connect(parent);
        receive_all(&mut server);
        assert!(is_served(&mut server, &child, 1));
    }
    // The end of its connections gives the VM new ones.
    descendants.truncate(10);
    receive_all(&mut server);
    let next = connect(descendants.last().unwrap());
    receive_all(&mut server);
    assert!(is_served(&mut server, &next, 1));
}

#[test]
fn a_vm_cannot_use_up_the_open_files_with_requests() {
    let (mut server, client) = server_with_limit(100);
    let greedy = connect(&client);
    let sibling = connect(&client);
    receive_all(&mut server);
    let descendants: Vec<_> = (0..5).map(|_| connect(&greedy)).collect();
    receive_all(&mut server);
    let file = File::open("/dev/null").unwrap();
    for (token, descendant) in (0..).zip(&descendants) {
        let message = Message::Ring { token, size: 8 }.to_bytes();
        send_with_files(descendant, &message, &[file.as_fd(); 10]).unwrap();
    }
    receive_all(&mut server);
    assert!(is_served(&mut server, &sibling, 5));
    assert!(is_served(&mut server, &client, 5));
    // The connections of the greedy VM still exist.
    assert_eq!(server.clients.len(), 8);
    let kept = server
        .clients
        .iter()
        .filter(|client| client.request.is_some());
    assert_eq!(kept.count(), 2);
}
