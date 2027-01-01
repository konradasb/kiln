//! Messages of a fixed size with files, for servers that other VMs need too.
//!
//! The sender writes each message at once. A server therefore never waits for the rest of a
//! message: an incomplete one is invalid.

use std::io::ErrorKind;
use std::os::fd::{AsFd, OwnedFd};

use crate::{is_temporary, receive_with_files_now};

/// The result of an attempt to receive a message.
#[derive(Debug)]
pub enum ReceivedMessage<M> {
    /// A message with its files.
    Message(M, Vec<OwnedFd>),
    /// A message with too many files, or with files that the server could not open. It has received
    /// only these. The client notices that the files are closed.
    WithoutFiles(Vec<OwnedFd>),
    /// No message. A client can keep a copy of the server's socket, and thus receive a message
    /// itself after the server has noticed it.
    Nothing,
    /// The connection must end. An invalid message can contain files.
    End(Vec<OwnedFd>),
}

/// Receives a message of `SIZE` bytes with its files, without waiting. `decode` returns `None` for
/// an invalid message, which ends the connection. The log calls the receiver `server`.
pub fn receive_message<const SIZE: usize, M>(
    socket: impl AsFd,
    server: &str,
    decode: impl FnOnce([u8; SIZE]) -> Option<M>,
) -> ReceivedMessage<M> {
    let mut bytes = [0; SIZE];
    let mut files = Vec::new();
    match receive_with_files_now(socket, &mut bytes, &mut files) {
        Ok(0) => ReceivedMessage::End(files),
        Ok(size) if size == SIZE => match decode(bytes) {
            Some(message) => ReceivedMessage::Message(message, files),
            None => ReceivedMessage::End(files),
        },
        Ok(_) => {
            log::debug!("{server} has received an incomplete message");
            ReceivedMessage::End(files)
        }
        Err(error) if error.kind() == ErrorKind::InvalidData => {
            log::debug!("{server} ignores a message: {error}");
            ReceivedMessage::WithoutFiles(files)
        }
        Err(error) if is_temporary(&error) => ReceivedMessage::Nothing,
        Err(error) => {
            log::debug!("{server} cannot receive a message: {error}");
            ReceivedMessage::End(files)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;
    use crate::send_with_files;

    /// Receives a message of two bytes, of which the first is zero.
    fn receive(socket: &UnixStream) -> ReceivedMessage<u8> {
        receive_message(socket, "the test", |[kind, value]| {
            (kind == 0).then_some(value)
        })
    }

    #[test]
    fn only_a_complete_and_valid_message_is_received() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        assert!(matches!(receive(&receiver), ReceivedMessage::Nothing));
        send_with_files(&sender, &[0, 7], &[sender.as_fd()]).unwrap();
        let ReceivedMessage::Message(7, files) = receive(&receiver) else {
            unreachable!("the message is complete");
        };
        assert_eq!(files.len(), 1);
        for invalid in [&[1, 7][..], &[0]] {
            send_with_files(&sender, invalid, &[sender.as_fd()]).unwrap();
            let ReceivedMessage::End(files) = receive(&receiver) else {
                unreachable!("the message is invalid");
            };
            assert_eq!(files.len(), 1);
        }
        drop((sender, files));
        assert!(matches!(receive(&receiver), ReceivedMessage::End(files) if files.is_empty()));
    }
}
