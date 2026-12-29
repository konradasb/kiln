//! Tests of a server that cannot accept a client. A socket that is not listening simulates the lack
//! of open files, because the real limit would affect the other tests of this process.

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
use std::{mem, thread};

use super::*;

/// Replaces the socket of the server with one that fails to accept, and returns the original.
fn break_listener(server: &mut Server) -> UnixListener {
    let socket = OwnedFd::from(UnixDatagram::unbound().unwrap());
    mem::replace(&mut server.listener, socket.into())
}

/// Sends a request for the list of VMs, and returns the client.
fn ask_for_list(directory: &Directory) -> UnixStream {
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    client.write_all(LIST.as_bytes()).unwrap();
    client
}

#[test]
fn the_server_pauses_after_a_failure() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut SimulatedService::default();
    assert_eq!(server.time_to_repetition(), None);
    let listener = break_listener(&mut server);
    server.serve(service);
    // The caller is not woken by the socket, but by the end of the pause.
    assert_eq!(server.files().count(), 0);
    assert!(server.time_to_repetition().unwrap() <= ACCEPT_PAUSE);

    server.listener = listener;
    let mut client = ask_for_list(&directory);
    while let Some(time_left) = server.time_to_repetition() {
        thread::sleep(time_left);
    }
    assert_eq!(server.files().count(), 1);
    let answer = receive(&mut server, &mut client, 1);
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    assert_eq!(server.time_to_repetition(), None);
}

#[test]
fn a_disconnected_client_does_not_block_the_next_snapshot() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let file = fs::File::create(directory.0.join("file")).unwrap();
    let files = [file.as_fd(), file.as_fd()];
    let mut client = ask_for_snapshot(&directory.socket(), [0, 1], &files);
    server.serve(service);
    assert_eq!(service.saving, SavingState::Writing);

    let _listener = break_listener(&mut server);
    server.serve(service);
    client.set_nonblocking(true).unwrap();
    assert_eq!(client.read(&mut [0]).unwrap(), 0);
    assert_eq!(service.saving, SavingState::Idle);
    assert!(!server.has_output());
}

#[test]
fn a_postponed_request_survives_a_failure() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    service.act("web", crate::Action::Start).unwrap();
    service.checks_until_pause = 2;
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    let request = "POST /v1/vms/web/pause HTTP/1.1\r\n\r\n";
    client.write_all(request.as_bytes()).unwrap();
    server.serve(service);
    let _listener = break_listener(&mut server);
    server.serve(service);
    // The request is repeated earlier than the attempt to accept clients.
    assert_eq!(server.time_to_repetition(), Some(REPETITION_INTERVAL));
    server.serve(service);
    let mut answer = [0; 13];
    client.read_exact(&mut answer).unwrap();
    assert_eq!(&answer, b"HTTP/1.1 200 ");
}
