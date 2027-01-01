//! Messages of a guest agent on the connection to the host.

use std::io::{self, ErrorKind, Read};

use arbitrary::Arbitrary;
use kiln_agent_protocol::{
    AttachedProgram, Ending, FromGuest, FromHost, MessageReader, ProtocolError, Reason, Refusal,
};

use super::{Kind, Name, entry};

/// A message on the connection.
#[derive(Arbitrary, Debug)]
pub(super) enum WireMessage<'data> {
    /// An entry of a copy.
    Entry(Vec<Name<'data>>, Kind),
    /// Output, or output of errors.
    Output(bool, &'data [u8]),
    /// The end of a program, with its exit code or its signal.
    Ended(bool, u8),
    /// An error.
    Refused(u8, &'data str),
    /// A connection to a server.
    Connected,
    /// The properties of a program.
    Attached(bool, bool),
    /// Any kind and content.
    Other(u8, &'data [u8]),
}

/// A change of a byte on the connection.
#[derive(Arbitrary, Clone, Copy, Debug)]
pub(super) struct Damage {
    /// The position.
    position: u16,
    /// The new value.
    byte: u8,
}

impl WireMessage<'_> {
    /// Returns the bytes of the message.
    fn bytes(&self) -> Vec<u8> {
        let message = match self {
            Self::Entry(names, kind) => FromGuest::Entry(entry(names, kind)),
            Self::Output(false, bytes) => FromGuest::Output(bytes.to_vec()),
            Self::Output(true, bytes) => FromGuest::ErrorOutput(bytes.to_vec()),
            Self::Ended(false, code) => FromGuest::Ended(Ending::Exited(*code)),
            Self::Ended(true, signal) => FromGuest::Ended(Ending::Signalled(*signal)),
            Self::Refused(reason, message) => FromGuest::Refused(Refusal {
                reason: match reason % 4 {
                    0 => Reason::NotFound,
                    1 => Reason::NotPermitted,
                    2 => Reason::Busy,
                    _ => Reason::Failed,
                },
                message: (*message).to_owned(),
            }),
            Self::Connected => FromGuest::Connected,
            Self::Attached(has_terminal, accepts_input) => FromGuest::Attached(AttachedProgram {
                has_terminal: *has_terminal,
                accepts_input: *accepts_input,
            }),
            Self::Other(kind, content) => {
                let size = u32::try_from(content.len()).unwrap();
                return [&[*kind], &size.to_le_bytes()[..], content].concat();
            }
        };
        let mut bytes = Vec::new();
        message.write(&mut bytes).unwrap();
        bytes
    }
}

/// A connection with a time limit, which delivers few bytes at once, and nothing each second time.
struct SlowConnection<'bytes> {
    /// The remaining bytes.
    bytes: &'bytes [u8],
    /// The maximum number of bytes for one read.
    count: usize,
    /// Whether the next read times out.
    is_late: bool,
}

impl Read for SlowConnection<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.is_late = !self.is_late;
        if self.is_late {
            return Err(ErrorKind::WouldBlock.into());
        }
        let count = self.count.min(buffer.len());
        self.bytes.read(&mut buffer[..count])
    }
}

/// Reads messages like the host, also in small parts. Messages contain no control characters for
/// the terminal of the user, and do not change when they are sent again.
pub(super) fn check(messages: &[WireMessage<'_>], damage: Option<Damage>, count: u8) {
    let mut bytes: Vec<u8> = messages.iter().flat_map(WireMessage::bytes).collect();
    if let Some(Damage { position, byte }) = damage
        && let Some(place) = bytes.get_mut(usize::from(position))
    {
        *place = byte;
    }

    let mut slow = SlowConnection {
        bytes: &bytes,
        count: usize::from(count) + 1,
        is_late: false,
    };
    let mut reader = MessageReader::default();
    let mut source = bytes.as_slice();
    loop {
        let in_parts = loop {
            match reader.read(&mut slow) {
                Err(ProtocolError::Interrupted(error)) if error.kind() == ErrorKind::WouldBlock => {
                }
                result => break result,
            }
        };
        let whole = FromGuest::read(&mut source).map_err(|error| error.to_string());
        assert_eq!(whole, in_parts.map_err(|error| error.to_string()));
        let message = match whole {
            Ok(Some(message)) => message,
            Ok(None) => break,
            Err(text) => {
                assert!(!text.contains(char::is_control), "{text:?}");
                break;
            }
        };
        if let FromGuest::Refused(refusal) = &message {
            assert!(!refusal.message.contains(char::is_control));
        }
        let mut again = Vec::new();
        message.write(&mut again).unwrap();
        let read = FromGuest::read(&mut again.as_slice()).unwrap();
        assert_eq!(read, Some(message));
    }
    let mut source = bytes.as_slice();
    while let Ok(Some(_)) = FromHost::read(&mut source) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Detects a target whose messages are all invalid.
    #[test]
    fn all_messages_of_the_model_are_readable() {
        let messages = [
            WireMessage::Entry(vec![Name::Other("a")], Kind::Link(0)),
            WireMessage::Output(true, b"b"),
            WireMessage::Ended(true, 9),
            WireMessage::Refused(0, "c\x1b"),
            WireMessage::Connected,
            WireMessage::Attached(true, false),
        ];
        let bytes: Vec<u8> = messages.iter().flat_map(WireMessage::bytes).collect();
        let mut source = bytes.as_slice();
        for _ in &messages {
            assert!(FromGuest::read(&mut source).unwrap().is_some());
        }
        assert_eq!(FromGuest::read(&mut source).unwrap(), None);
        check(&messages, None, 0);
    }
}
