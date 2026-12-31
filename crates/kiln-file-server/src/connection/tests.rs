//! Tests with a server that sends invalid replies, late ones, or none.

use std::fs::File;
use std::io::Write;
use std::thread;

use kiln_unix_socket::receive_with_files;

use super::*;
use crate::serve_unconfined;

/// Returns a connection to a server that has already sent these bytes, and the socket of the
/// server.
fn connection_with(reply: &[u8]) -> (Connection, UnixStream) {
    let (near, mut far) = UnixStream::pair().unwrap();
    far.write_all(reply).unwrap();
    (Connection::new(near).unwrap(), far)
}

/// Returns a frame with this payload.
fn frame(payload: &[u8]) -> Vec<u8> {
    let size = u32::try_from(payload.len()).unwrap();
    [ReplyHeader::new(size, None).as_bytes(), payload].concat()
}

#[test]
fn a_refused_state_leaves_the_connection_usable() {
    let refusal = Errno::INVAL.raw_os_error();
    let replies = [refusal, 0].map(|status| frame(&status.to_ne_bytes()));
    let (connection, _server) = connection_with(&replies.concat());
    let error = connection.restore(None).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(refusal));
    assert!(!connection.is_lost());
    connection.restore(None).unwrap();
}

#[test]
fn a_status_of_the_wrong_size_is_an_error() {
    for payload in [&[][..], &[0; 3], &[0; 8]] {
        let (connection, _server) = connection_with(&frame(payload));
        let error = connection.restore(None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData, "{payload:?}");
    }
}

#[test]
fn a_server_with_an_invalid_reply_is_lost() {
    let too_large = ReplyHeader::new(MAX_STATE + 1, None);
    let complete = frame(b"content");
    let replies = [
        (too_large.as_bytes(), ErrorKind::InvalidData),
        // The server exits before the reply, within the header, and within the payload.
        (&[], ErrorKind::UnexpectedEof),
        (&complete[..3], ErrorKind::UnexpectedEof),
        (&complete[..complete.len() - 1], ErrorKind::UnexpectedEof),
    ];
    for (reply, expected) in replies {
        let (connection, server) = connection_with(reply);
        server.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(connection.restore(None).unwrap_err().kind(), expected);
        assert!(connection.is_lost());
        // A snapshot remains possible.
        let saved = connection.save(ByteSize::ZERO).unwrap();
        assert_eq!(saved, SavedFiles::of_lost_server(0));
    }
}

#[test]
fn a_silent_server_does_not_block_forever() {
    let (connection, _server) = connection_with(&frame(b"content")[..3]);
    let deadline = Deadline::after(Duration::from_millis(20));
    let result = receive_reply(connection.socket(), deadline);
    assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
}

#[test]
fn a_slow_server_remains_usable() {
    const SHORT: Duration = Duration::from_millis(20);
    let (connection, far) = connection_with(&[]);
    for (header, files) in [
        (FrameHeader::save(0), &[][..]),
        (FrameHeader::new(FrameKind::Fork, 0), &[far.as_fd()]),
    ] {
        let error = connection.ask(&header, files, SHORT).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }
    assert!(connection.is_server_running());
    // The server now handles both frames, although nobody waits for its replies.
    let server = thread::spawn(move || {
        let directory = File::open(std::env::temp_dir()).unwrap();
        let attributes = ExtendedAttributes::Unsupported;
        serve_unconfined(directory.into(), Access::ReadOnly, attributes, &far)
    });
    connection.restore(None).unwrap();
    connection.save(ByteSize::ZERO).unwrap();
    // This server cannot fork.
    let error = connection.fork_server().unwrap_err();
    assert_ne!(error.kind(), ErrorKind::TimedOut);
    assert!(connection.is_server_running());
    drop(connection);
    server.join().unwrap().unwrap();
}

#[test]
fn a_server_without_free_descriptors_remains_usable() {
    let (connection, far) = connection_with(&[]);
    thread::scope(|scope| {
        let saving = scope.spawn(|| connection.save(ByteSize::ZERO));
        // The server loses the attached socket, as it does at the limit of open files.
        let mut frame = [0; size_of::<FrameHeader>()];
        let mut files = Vec::new();
        receive_with_files(&far, &mut frame, &mut files).unwrap();
        drop(files);
        let error = saving.join().unwrap().unwrap_err();
        assert_eq!(Errno::from_io_error(&error), Some(Errno::MFILE));
    });
    assert!(connection.is_server_running());
}

#[test]
fn a_server_that_exits_during_a_snapshot_is_lost() {
    let (connection, far) = connection_with(&[]);
    thread::scope(|scope| {
        let saving = scope.spawn(|| connection.save(ByteSize::ZERO));
        poll(&mut [PollFd::new(&far, PollFlags::IN)], None).unwrap();
        drop(far);
        let error = saving.join().unwrap().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
    });
    assert!(connection.is_lost());
    let saved = connection.save(ByteSize::ZERO).unwrap();
    assert_eq!(saved, SavedFiles::of_lost_server(0));
}

/// Returns the state after the exit of a server that has started with this state.
fn saved_after_loss(state: &SavedFiles) -> SavedFiles {
    let (connection, server) = connection_with(&frame(&0i32.to_ne_bytes()));
    connection.restore(Some(state)).unwrap();
    drop(server);
    connection.save(ByteSize::ZERO).unwrap()
}

#[test]
fn numbers_of_lost_servers_are_not_reused() {
    // The state of a lost server in Kiln 1.0.1.
    let first = saved_after_loss(&SavedFiles::default());
    assert!(first.next_node > 1 << 40 && first.next_handle > 1 << 40);
    let second = saved_after_loss(&first);
    assert!(second.next_node > first.next_node + (1 << 40));
    assert!(second.next_handle > first.next_handle + (1 << 40));
}
