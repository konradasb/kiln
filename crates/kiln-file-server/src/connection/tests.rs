//! Tests with a server that sends invalid replies, or none.

use std::io::Write;

use super::*;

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
        assert_eq!(connection.save().unwrap_err().kind(), expected);
        assert!(connection.is_lost());
        // A snapshot remains possible.
        assert_eq!(connection.save().unwrap(), SavedFiles::default());
    }
}

#[test]
fn a_silent_server_does_not_block_forever() {
    let (connection, _server) = connection_with(&frame(b"content")[..3]);
    let header = FrameHeader::new(FrameKind::Save, 0);
    let deadline = Deadline::after(Duration::from_millis(20));
    let result = connection.try_to_exchange(&header, &[], &[], deadline);
    assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
}
