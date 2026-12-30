//! Tests over real sockets.

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::{env, fs, process, thread};

use libc::{SIGUSR1, c_int, c_void, siginfo_t};
use rustix::fs::{OFlags, fcntl_getfl};
use rustix::net::{
    AddressFamily, SocketAddrUnix, SocketFlags, SocketType, accept, bind, listen, socket,
    socket_with, socketpair,
};
use vmm_sys_util::signal::{Killable, register_signal_handler};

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
fn files_of_a_message_can_be_ignored() {
    let (mut socket, other) = pair();
    assert!(socket.receive_without_files().unwrap().is_none());
    let null = File::open("/dev/null").unwrap();
    send(&other, b"\"one\"", &[&null, &null]);
    assert_eq!(socket.receive_without_files().unwrap().unwrap(), "one");
    send(&other, &vec![b' '; MAX_MESSAGE_SIZE + 1], &[]);
    let error = socket.receive_without_files().unwrap_err();
    assert!(matches!(error, MessageError::Connection(_)), "{error}");
    drop(other);
    let error = socket.receive_without_files().unwrap_err();
    assert!(matches!(error, MessageError::Closed), "{error}");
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
fn a_slow_program_gets_all_messages_within_the_time() {
    let (mut socket, other) = pair();
    let mut sent = 0;
    while socket.unsent().next().is_none() {
        socket.queue("message".to_owned());
        sent += 1;
        socket.flush().unwrap();
    }
    let receiver = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        let receive = || receive_with_files(&other, &mut [0; 64], &mut Vec::new());
        for _ in 0..sent {
            receive().unwrap();
        }
    });
    socket.flush_within(Duration::from_secs(60));
    assert_eq!(socket.unsent().count(), 0);
    receiver.join().unwrap();
}

#[test]
fn a_wait_for_a_message_ends_with_the_message_the_connection_or_the_time() {
    let (socket, other) = pair();
    let time = Duration::from_millis(20);
    let started = Instant::now();
    assert!(!socket.wait_within(time).unwrap());
    assert!(started.elapsed() >= time);
    send(&other, b"\"message\"", &[]);
    assert!(socket.wait_within(Duration::ZERO).unwrap());
    let (socket, other) = pair();
    drop(other);
    assert!(socket.wait_within(Duration::from_secs(60)).unwrap());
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

/// A signal handler without effect.
extern "C" fn ignore(_signal: c_int, _info: *mut siginfo_t, _context: *mut c_void) {}

#[test]
fn a_signal_does_not_end_the_wait_for_a_busy_program() {
    const TIMEOUT: Duration = Duration::from_millis(200);
    register_signal_handler(SIGUSR1, ignore).unwrap();
    let path = env::temp_dir().join(format!("kiln-message-socket-busy-{}", process::id()));
    let (family, kind) = (AddressFamily::UNIX, SocketType::SEQPACKET);
    let listener = socket_with(family, kind, SocketFlags::NONBLOCK, None).unwrap();
    bind(&listener, &SocketAddrUnix::new(&path).unwrap()).unwrap();
    // The queue has space for one connection.
    listen(&listener, 0).unwrap();
    let first = connect_now(&path).unwrap();
    let refused = connect(&path, Duration::from_millis(20)).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::WouldBlock);

    let connect_with_signals = |timeout| {
        let path = path.clone();
        let connecting = thread::spawn(move || connect(&path, timeout));
        let started = Instant::now();
        while !connecting.is_finished() {
            connecting.kill(SIGUSR1).unwrap();
            if started.elapsed() > TIMEOUT && timeout > TIMEOUT {
                let _ = accept(&listener);
            }
        }
        (connecting.join().unwrap(), started.elapsed())
    };
    let (refused, elapsed) = connect_with_signals(TIMEOUT);
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::WouldBlock);
    assert!(elapsed >= TIMEOUT, "{elapsed:?}");
    let (accepted, _) = connect_with_signals(Duration::from_secs(60));
    // The program must not block this process later.
    let flags = fcntl_getfl(accepted.unwrap()).unwrap();
    assert!(flags.contains(OFlags::NONBLOCK));
    drop(first);
    fs::remove_file(&path).unwrap();
}

#[test]
fn a_displayed_message_is_short_and_has_no_control_characters() {
    assert_eq!(displayable("no\x1b[2J chunk\n"), "no [2J chunk ");
    assert_eq!(displayable(&"é".repeat(600)).chars().count(), 500);
}
