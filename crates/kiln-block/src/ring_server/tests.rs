use std::fs::File;
use std::io::Write;

use kiln_unix_socket::send_with_files;

use super::*;

/// Returns a server with one client, and the socket of the client.
fn server() -> (Server, UnixStream) {
    let (client, socket) = UnixStream::pair().unwrap();
    let server = Server {
        clients: vec![Client::new(socket.into())],
        listener: None,
        root: root_directory().unwrap(),
    };
    (server, client)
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
    let socket = Message::Socket(SocketName::new("disks.sock".as_ref()).unwrap());
    for message in [Message::Listener, Message::Connection, ring, socket] {
        assert_eq!(Message::from_bytes(&message.to_bytes()), Some(message));
    }
    assert_eq!(Message::from_bytes(&[4; MESSAGE_SIZE]), None);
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
    assert_eq!(server.request_of(2).unwrap().unwrap().size, 16);
    assert_eq!(server.request_of(1).unwrap().unwrap().size, 8);
    assert!(server.request_of(1).unwrap().is_none());
    // The search for a request replaces an earlier one of the same VM.
    request(&first, 3, 8);
    request(&first, 4, 8);
    assert!(server.request_of(4).unwrap().is_some());
    assert!(server.request_of(3).unwrap().is_none());
}

#[test]
fn a_vm_cannot_affect_the_requests_of_others() {
    let (mut server, client) = server();
    let victim = connect(&client);
    request(&victim, 1, 8);
    for token in 2..100 {
        request(&client, token, 16);
    }
    assert_eq!(server.request_of(1).unwrap().unwrap().size, 8);
    // An incomplete message ends only the connection of its sender.
    (&client).write_all(&[1]).unwrap();
    while server.has_message().unwrap() {
        server.receive_messages(None).unwrap();
    }
    assert_eq!(server.clients.len(), 1);
    request(&victim, 1, 32);
    assert_eq!(server.request_of(1).unwrap().unwrap().size, 32);
    drop(victim);
    assert!(server.request_of(1).unwrap().is_none());
    assert!(server.clients.is_empty());
}
