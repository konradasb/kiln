//! Tests of the greeting with a real server.

use std::fs::File;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;
use std::{fs, thread};

use kiln_message_socket::MessageSocket;
use kiln_test_files::unused_path;

use super::*;

const PIECES: (u64, u64) = (8192, 4096);

/// Calls a function with a server, and removes the socket afterwards.
fn with_server(test: impl FnOnce(&Path, DiskServer)) {
    let path = unused_path("greeting");
    test(&path, DiskServer::listen(&path).unwrap());
    fs::remove_file(path).unwrap();
}

#[test]
fn the_answer_of_the_server_is_left_in_the_socket() {
    with_server(|path, server| {
        let greeting = {
            let path = path.to_owned();
            thread::spawn(move || greet(&path, "debian", Duration::from_secs(60)).unwrap())
        };
        let mut client = server.accept().unwrap();
        let cache = File::open("/dev/null").unwrap();
        let pieces = Pieces::new(PIECES.0, PIECES.1).unwrap();
        assert_eq!(client.greet(pieces, &cache).unwrap(), "debian");
        let socket = greeting.join().unwrap();
        let mut connection = MessageSocket::<KilnMessage, ServerMessage>::new(socket);
        let (answer, file) = connection.receive().unwrap().unwrap();
        let expected = ServerMessage::Welcome {
            version: VERSION,
            disk_bytes: PIECES.0,
            piece_bytes: PIECES.1,
        };
        assert_eq!((answer, file.is_some()), (expected, true));
    });
}

#[test]
fn a_silent_server_is_an_error() {
    with_server(|path, _server| {
        let error = greet(path, "debian", Duration::from_millis(50)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    });
    let error = greet(Path::new("/missing"), "debian", Duration::from_secs(60)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
}
