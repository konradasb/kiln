//! Tests of the framing and the message format.

use std::io::{self, Cursor, Read};

use proptest::prelude::*;

use super::*;

fn from_host(messages: &[FromHost]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for message in messages {
        message.write(&mut bytes).unwrap();
    }
    bytes
}

/// Returns the content of the only message, as text.
fn json(message: &FromHost) -> String {
    let bytes = from_host(std::slice::from_ref(message));
    let length = u32::from_le_bytes(bytes[1..5].try_into().unwrap());
    assert_eq!(bytes.len(), 5 + usize::try_from(length).unwrap());
    String::from_utf8(bytes[5..].to_vec()).unwrap()
}

#[test]
fn others_can_write_a_request() {
    let command = Command {
        program: "ls".to_owned(),
        arguments: vec!["-l".to_owned()],
        ..Command::default()
    };
    let request = FromHost::Request(Request::Run(command));
    assert_eq!(
        json(&request),
        r#"{"run":{"program":"ls","arguments":["-l"]}}"#
    );
    let short = br#"{"run":{"program":"ls"}}"#;
    let mut bytes = vec![1, u8::try_from(short.len()).unwrap(), 0, 0, 0];
    bytes.extend_from_slice(short);
    let read = FromHost::read(&mut bytes.as_slice()).unwrap().unwrap();
    assert!(matches!(read, FromHost::Request(Request::Run(command)) if command.program == "ls"));
}

#[test]
fn entries_and_controls_look_as_documented() {
    let entry = |kind| {
        json(&FromHost::Entry(Entry {
            path: vec!["a".to_owned()],
            kind,
            mode: 0o644,
        }))
    };
    assert_eq!(
        entry(EntryKind::File),
        r#"{"path":["a"],"kind":"file","mode":420}"#
    );
    let target = "b".to_owned();
    assert_eq!(
        entry(EntryKind::Link { target }),
        r#"{"path":["a"],"kind":"link","target":"b","mode":420}"#
    );
    assert_eq!(
        json(&FromHost::Control(Control::Signal(15))),
        r#"{"signal":15}"#
    );
}

#[test]
fn a_connection_to_a_server_looks_as_documented() {
    let request = FromHost::Request(Request::Connect { port: 8080 });
    assert_eq!(json(&request), r#"{"connect":{"port":8080}}"#);
    let mut bytes = Vec::new();
    FromGuest::Connected.write(&mut bytes).unwrap();
    assert_eq!(bytes, b"\x09\x02\0\0\0{}");
    let later = br#"{"family":6}"#;
    let mut bytes = vec![9, u8::try_from(later.len()).unwrap(), 0, 0, 0];
    bytes.extend_from_slice(later);
    let read = FromGuest::read(&mut bytes.as_slice()).unwrap();
    assert_eq!(read, Some(FromGuest::Connected));
    let refusal = r#"{"reason":"port-closed","message":"nobody listens"}"#;
    let refusal: Refusal = serde_json::from_str(refusal).unwrap();
    assert_eq!(refusal.reason, Reason::PortClosed);
}

/// A connection that provides one byte before each error.
struct SlowSource<'a> {
    bytes: &'a [u8],
    error: io::ErrorKind,
    is_late: bool,
}

impl Read for SlowSource<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.is_late = !self.is_late;
        if self.is_late {
            return Err(self.error.into());
        }
        self.bytes.read(&mut buffer[..1])
    }
}

#[test]
fn a_reader_continues_after_a_timeout_and_a_signal() {
    let sent = [
        FromGuest::Output(b"text".to_vec()),
        FromGuest::Output(Vec::new()),
    ];
    let mut bytes = Vec::new();
    for message in &sent {
        message.write(&mut bytes).unwrap();
    }
    // The caller learns only of the timeouts: one before each byte, and one before the end.
    for (error, reports) in [
        (io::ErrorKind::TimedOut, bytes.len() + 1),
        (io::ErrorKind::Interrupted, 0),
    ] {
        let mut source = SlowSource {
            bytes: &bytes,
            error,
            is_late: false,
        };
        let mut reader = MessageReader::default();
        let (mut received, mut errors) = (Vec::new(), Vec::new());
        loop {
            match reader.read(&mut source) {
                Ok(Some(message)) => received.push(message),
                Ok(None) => break,
                Err(ProtocolError::Interrupted(error)) => errors.push(error.kind()),
                Err(error) => panic!("{error}"),
            }
        }
        assert_eq!(received, sent);
        assert_eq!(errors, vec![error; reports]);
    }
}

#[test]
fn messages_come_as_they_were_sent() {
    let sent = [
        FromHost::Request(Request::WriteFiles {
            path: "/tmp".to_owned(),
            name: "x".to_owned(),
        }),
        FromHost::Entry(Entry {
            path: Vec::new(),
            kind: EntryKind::Directory,
            mode: 0o755,
        }),
        FromHost::Input(vec![0xff; MAX_CONTENT_SIZE]),
        FromHost::Input(Vec::new()),
    ];
    let mut source = Cursor::new(from_host(&sent));
    for message in sent {
        assert_eq!(FromHost::read(&mut source).unwrap(), Some(message));
    }
    assert_eq!(FromHost::read(&mut source).unwrap(), None);
}

#[test]
fn the_guest_cannot_ask_for_much_memory() {
    let mut bytes = &[5, 1, 0, 1, 0][..];
    let error = FromGuest::read(&mut bytes).unwrap_err();
    assert!(matches!(error, ProtocolError::TooLarge { size: 0x1_0001 }));
    let large = FromGuest::Output(vec![0; MAX_CONTENT_SIZE + 1]);
    large.write(&mut Vec::new()).unwrap_err();
}

#[test]
fn each_side_has_messages_of_its_own() {
    let input = from_host(&[FromHost::Input(b"text".to_vec())]);
    let error = FromGuest::read(&mut input.as_slice()).unwrap_err();
    assert!(matches!(error, ProtocolError::UnknownKind { kind: 4 }));
}

#[test]
fn a_refusal_cannot_control_a_terminal() {
    let refusal = FromGuest::Refused(Refusal {
        reason: Reason::Failed,
        message: "a\u{1b}[2J\u{9b}\nė".to_owned(),
    });
    let mut bytes = Vec::new();
    refusal.write(&mut bytes).unwrap();
    let received = FromGuest::read(&mut bytes.as_slice()).unwrap();
    let message = "a\u{fffd}[2J\u{fffd}\u{fffd}ė".to_owned();
    let reason = Reason::Failed;
    assert_eq!(
        received,
        Some(FromGuest::Refused(Refusal { reason, message }))
    );
}

#[test]
fn an_invalid_message_cannot_control_a_terminal() {
    // An entry whose kind is an escape sequence.
    let content = br#"{"path":[],"mode":0,"kind":"\u001b[2J"}"#;
    let mut bytes = Vec::new();
    frame::write(&mut bytes, 3, content).unwrap();
    let error = FromGuest::read(&mut bytes.as_slice()).unwrap_err();
    let cause = std::error::Error::source(&error).unwrap().to_string();
    for text in [error.to_string(), cause] {
        assert!(!text.contains(char::is_control), "{text:?}");
        assert!(text.contains("\u{fffd}[2J"), "{text:?}");
    }
}

#[test]
fn a_reason_of_a_newer_agent_is_another_one() {
    let refusal = r#"{"reason":"tired","message":"later"}"#;
    let refusal: Refusal = serde_json::from_str(refusal).unwrap();
    assert_eq!(refusal.reason, Reason::Failed);
}

proptest! {
    #[test]
    fn anything_can_come(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        let _ = FromHost::read(&mut bytes.as_slice());
        let _ = FromGuest::read(&mut bytes.as_slice());
    }

    #[test]
    fn a_message_that_is_cut_off_is_an_error(size in 1_usize..9) {
        let bytes = from_host(&[FromHost::Input(b"text".to_vec())]);
        let error = FromHost::read(&mut &bytes[..size]).unwrap_err();
        prop_assert!(matches!(error, ProtocolError::Interrupted(_)));
    }
}

#[test]
fn a_configuration_survives_the_file() {
    let configuration = GuestConfiguration {
        program: MainProgram {
            command: vec!["sh".to_owned(), "-c".to_owned(), "echo \"ä\n\"".to_owned()],
            environment: [("A".to_owned(), "b c".to_owned())].into(),
            user: Some("web:users".to_owned()),
            directory: None,
            stop_signal: 15,
        },
        start: Start::Immediately,
        input: ProgramInput::Closed,
        host_name: "web".to_owned(),
        network: None,
    };
    for input in [
        ProgramInput::Closed,
        ProgramInput::Pipe,
        ProgramInput::Terminal,
    ] {
        let configuration = GuestConfiguration {
            input,
            ..configuration.clone()
        };
        let bytes = configuration.to_bytes().unwrap();
        let read = GuestConfiguration::read(bytes.as_slice()).unwrap();
        assert_eq!(read, configuration);
        // An older agent refuses fields that it does not know.
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(text.contains(r#""input""#), input != ProgramInput::Closed);
    }
    GuestConfiguration::read(&b"{}"[..]).unwrap_err();
}

#[test]
fn a_client_can_attach_with_and_without_a_terminal() {
    let attach = |terminal| json(&FromHost::Request(Request::Attach { terminal }));
    assert_eq!(attach(None), r#"{"attach":{}}"#);
    let size = TerminalSize {
        rows: 24,
        columns: 80,
    };
    assert_eq!(
        attach(Some(size)),
        r#"{"attach":{"terminal":{"rows":24,"columns":80}}}"#
    );
}

#[test]
fn a_client_learns_the_properties_of_a_running_program() {
    let request = FromHost::Request(Request::AttachRunning { terminal: None });
    assert_eq!(json(&request), r#"{"attach_running":{}}"#);
    let program = AttachedProgram {
        has_terminal: true,
        accepts_input: false,
    };
    let mut bytes = Vec::new();
    FromGuest::Attached(program).write(&mut bytes).unwrap();
    let content = br#"{"terminal":true,"input":false}"#;
    assert_eq!(bytes[..5], [10, 31, 0, 0, 0]);
    assert_eq!(bytes[5..], *content);
    let later = br#"{"terminal":true,"input":false,"new":1}"#;
    let mut bytes = vec![10, u8::try_from(later.len()).unwrap(), 0, 0, 0];
    bytes.extend_from_slice(later);
    let read = FromGuest::read(&mut bytes.as_slice()).unwrap();
    assert_eq!(read, Some(FromGuest::Attached(program)));
    let refusal = r#"{"reason":"no-program","message":"no"}"#;
    let refusal: Refusal = serde_json::from_str(refusal).unwrap();
    assert_eq!(refusal.reason, Reason::NoProgram);
}
