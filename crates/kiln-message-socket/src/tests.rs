//! Tests over real sockets.

use std::os::unix::net::UnixStream;
use std::path::Path;

use rustix::net::{AddressFamily, SocketFlags, SocketType, socket, socketpair};

use super::*;

/// Returns a connection for text messages, and the other end.
fn pair() -> (MessageSocket<String, String>, OwnedFd) {
    let flags = SocketFlags::CLOEXEC;
    let pair = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, flags, None);
    let (own, other) = pair.unwrap();
    (MessageSocket::new(adopt(own).unwrap()), other)
}

/// Sends a packet with files from the other end.
fn send(other: &OwnedFd, packet: &[u8], files: &[&File]) {
    let files: Vec<_> = files.iter().map(|file| file.as_fd()).collect();
    send_with_files(other, packet, &files).unwrap();
}

#[test]
fn a_message_carries_at_most_one_file() {
    let (mut socket, other) = pair();
    let null = File::open("/dev/null").unwrap();
    assert!(socket.receive().unwrap().is_none());
    send(&other, b"\"one\"", &[&null]);
    send(&other, b"\"two\"", &[]);
    let (message, file) = socket.receive().unwrap().unwrap();
    assert_eq!((message.as_str(), file.is_some()), ("one", true));
    let (message, file) = socket.receive().unwrap().unwrap();
    assert_eq!((message.as_str(), file.is_some()), ("two", false));
    send(&other, b"\"three\"", &[&null, &null]);
    let error = socket.receive().unwrap_err();
    assert!(matches!(error, MessageError::SeveralFiles), "{error}");
}

#[test]
fn an_invalid_or_long_packet_is_an_error() {
    let (mut socket, other) = pair();
    send(&other, b"\"open", &[]);
    let error = socket.receive().unwrap_err();
    assert!(matches!(error, MessageError::Invalid(_)), "{error}");
    send(&other, &vec![b' '; MAX_MESSAGE_SIZE + 1], &[]);
    let error = socket.receive().unwrap_err();
    assert!(matches!(error, MessageError::Connection(_)), "{error}");
}

#[test]
fn messages_wait_for_space_in_the_socket() {
    let (mut socket, other) = pair();
    let mut sent = 0;
    while socket.unsent().next().is_none() {
        socket.queue(sent.to_string());
        sent += 1;
        socket.flush().unwrap();
    }
    assert_eq!(socket.awaited(), PollFlags::IN | PollFlags::OUT);
    socket.flush_within(Duration::from_millis(1));
    assert_eq!(socket.unsent().count(), 1);
    let mut packet = [0; 64];
    for number in 0..sent {
        let size = receive_with_files(&other, &mut packet, &mut Vec::new()).unwrap();
        assert_eq!(packet[..size], *format!("\"{number}\"").as_bytes());
        socket.flush().unwrap();
    }
    assert_eq!(socket.awaited(), PollFlags::IN);
}

#[test]
fn a_message_is_sent_with_a_file_or_not_at_all() {
    let (socket, other) = pair();
    let null = File::open("/dev/null").unwrap();
    let message = "file".to_owned();
    let mut sent = 0;
    while socket.send_now(&message, Some(null.as_fd())).unwrap() == Sending::Sent {
        sent += 1;
    }
    let mut files = Vec::new();
    for _ in 0..sent {
        receive_with_files(&other, &mut [0; 64], &mut files).unwrap();
    }
    assert_eq!(files.len(), sent);
    assert_eq!(socket.send_now(&message, None).unwrap(), Sending::Sent);
    drop(other);
    assert_eq!(socket.send_now(&message, None).unwrap(), Sending::Closed);
}

#[test]
fn the_last_messages_arrive_after_the_end_of_the_connection() {
    let (mut socket, other) = pair();
    socket.queue("unread".to_owned());
    socket.flush().unwrap();
    send(&other, b"\"last\"", &[]);
    drop(other);
    socket.queue("late".to_owned());
    socket.flush().unwrap();
    assert_eq!(socket.unsent().count(), 0);
    assert_eq!(socket.receive().unwrap().unwrap().0, "last");
    assert!(matches!(socket.receive(), Err(MessageError::Closed)));
}

#[test]
fn only_a_connection_for_messages_is_adopted() {
    let (stream, _peer) = UnixStream::pair().unwrap();
    let unconnected = socket(AddressFamily::UNIX, SocketType::SEQPACKET, None).unwrap();
    let null = File::open("/dev/null").unwrap();
    for other in [stream.into(), unconnected, null.into()] {
        assert!(adopt(other).is_err());
    }
    let path = Path::new("/nonexistent/socket");
    assert!(connect(path, Duration::from_secs(1)).is_err());
    assert!(connect_now(path).is_err());
}

#[test]
fn a_displayed_message_is_short_and_has_no_control_characters() {
    assert_eq!(displayable("no\x1b[2J chunk\n"), "no [2J chunk ");
    assert_eq!(displayable(&"é".repeat(600)).chars().count(), 500);
}
