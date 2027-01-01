//! The messages in both directions, with the numbers of their kinds.

use std::collections::BTreeMap;
use std::io::{Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::frame::{self, Frame, PartialFrame, ProtocolError};

/// The number of [`FromHost::Request`].
const REQUEST: u8 = 1;
/// The number of [`FromHost::Control`].
const CONTROL: u8 = 2;
/// The number of [`Entry`], in both directions.
const ENTRY: u8 = 3;
/// The number of [`FromHost::Input`].
const INPUT: u8 = 4;
/// The number of [`FromGuest::Output`].
const OUTPUT: u8 = 5;
/// The number of [`FromGuest::ErrorOutput`].
const ERROR_OUTPUT: u8 = 6;
/// The number of [`FromGuest::Ended`].
const ENDED: u8 = 7;
/// The number of [`FromGuest::Refused`].
const REFUSED: u8 = 8;
/// The number of [`FromGuest::Connected`].
const CONNECTED: u8 = 9;
/// The number of [`FromGuest::Attached`].
const ATTACHED: u8 = 10;

/// A message from the host.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum FromHost {
    /// The operation. It is sent once, as the first message.
    Request(Request),
    /// A signal or a new terminal size for the command.
    Control(Control),
    /// The next file or directory for the guest. The content of a file follows as input.
    Entry(Entry),
    /// Input of the command, content of the current file, or data for the server. An empty message
    /// marks the end.
    Input(Vec<u8>),
}

impl FromHost {
    /// Reads the next message. Returns `None` if the host has closed the connection.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or the message is invalid.
    pub fn read(source: &mut impl Read) -> Result<Option<Self>, ProtocolError> {
        let Some(frame) = Frame::read(source)? else {
            return Ok(None);
        };
        Ok(Some(match frame.kind {
            REQUEST => Self::Request(parse(&frame)?),
            CONTROL => Self::Control(parse(&frame)?),
            ENTRY => Self::Entry(parse(&frame)?),
            INPUT => Self::Input(frame.content),
            kind => return Err(ProtocolError::UnknownKind { kind }),
        }))
    }

    /// Sends the message.
    ///
    /// # Errors
    ///
    /// Fails if the connection breaks, or the message is too large.
    pub fn write(&self, sink: &mut impl Write) -> Result<(), ProtocolError> {
        match self {
            Self::Request(request) => write_json(sink, REQUEST, request),
            Self::Control(control) => write_json(sink, CONTROL, control),
            Self::Entry(entry) => write_json(sink, ENTRY, entry),
            Self::Input(bytes) => frame::write(sink, INPUT, bytes),
        }
    }
}

/// A message from the agent.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum FromGuest {
    /// The next file or directory for the host. The content of a file follows as output.
    Entry(Entry),
    /// Standard output of the command, content of the current file, or data of the server. An empty
    /// message marks the end of the data of a server.
    Output(Vec<u8>),
    /// Standard error of the command. With a terminal, all output is in [`Self::Output`].
    ErrorOutput(Vec<u8>),
    /// The operation is complete. This is the last message.
    Ended(Ending),
    /// The operation failed, possibly after a part of it. This is the last message.
    Refused(Refusal),
    /// The server has accepted the connection. Its data follows as output.
    Connected,
    /// The connection is attached to the running program. The output of the program follows.
    Attached(AttachedProgram),
}

impl FromGuest {
    /// Reads the next message. Returns `None` if the guest has closed the connection.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or the message is invalid.
    pub fn read(source: &mut impl Read) -> Result<Option<Self>, ProtocolError> {
        Frame::read(source)?.map(Self::parse).transpose()
    }

    /// Interprets a message of the guest.
    fn parse(frame: Frame) -> Result<Self, ProtocolError> {
        Ok(match frame.kind {
            ENTRY => Self::Entry(parse(&frame)?),
            OUTPUT => Self::Output(frame.content),
            ERROR_OUTPUT => Self::ErrorOutput(frame.content),
            ENDED => Self::Ended(parse(&frame)?),
            REFUSED => Self::Refused(parse::<Refusal>(&frame)?.without_control_characters()),
            // Later versions can add fields, so the content is not checked.
            CONNECTED => Self::Connected,
            ATTACHED => Self::Attached(parse(&frame)?),
            kind => return Err(ProtocolError::UnknownKind { kind }),
        })
    }

    /// Sends the message.
    ///
    /// # Errors
    ///
    /// Fails if the connection breaks, or the message is too large.
    pub fn write(&self, sink: &mut impl Write) -> Result<(), ProtocolError> {
        match self {
            Self::Entry(entry) => write_json(sink, ENTRY, entry),
            Self::Output(bytes) => frame::write(sink, OUTPUT, bytes),
            Self::ErrorOutput(bytes) => frame::write(sink, ERROR_OUTPUT, bytes),
            Self::Ended(ending) => write_json(sink, ENDED, ending),
            Self::Refused(refusal) => write_json(sink, REFUSED, refusal),
            Self::Connected => frame::write(sink, CONNECTED, b"{}"),
            Self::Attached(program) => write_json(sink, ATTACHED, program),
        }
    }
}

/// Reads messages of the guest from a connection with a time limit. A message can arrive in parts,
/// and the next call continues after a timeout.
#[derive(Debug, Default)]
pub struct MessageReader {
    /// The received part of the next message.
    partial: PartialFrame,
}

impl MessageReader {
    /// Reads the next message. Returns `None` if the guest has closed the connection.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or the message is invalid. After an error of `source` that is
    /// temporary, such as a timeout, the reader remains usable.
    pub fn read(&mut self, source: &mut impl Read) -> Result<Option<FromGuest>, ProtocolError> {
        let frame = self.partial.complete(source)?;
        frame.map(FromGuest::parse).transpose()
    }
}

/// The operation of a connection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Request {
    /// Runs a command, and transfers its input and output.
    Run(Command),
    /// Receives files and directories from the host. An empty input message without a preceding
    /// file marks the end.
    WriteFiles {
        /// The destination in the guest.
        path: String,
        /// The name of the copy if the destination is an existing directory. If the name is empty,
        /// the agent refuses such a destination.
        name: String,
    },
    /// Sends a file or a directory tree.
    ReadFiles {
        /// The path in the guest.
        path: String,
    },
    /// Connects to a TCP port on the loopback address of the guest, and transfers data in both
    /// directions. Older agents refuse the request as invalid.
    Connect {
        /// The port.
        port: u16,
    },
    /// Transfers the input and output of the program in the guest's configuration, like
    /// [`Self::Run`], and starts it if it waits for this request. Only an agent that is the init
    /// process of its guest accepts the request, and only once. If the connection ends, the
    /// program continues, and its output goes to the serial console.
    Attach {
        /// The terminal size, or `None` for a program without a terminal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<TerminalSize>,
    },
    /// Attaches to the program in the guest's configuration while it is running. The agent answers
    /// with [`FromGuest::Attached`], and transfers input and output like [`Self::Run`]. The output
    /// also goes to the serial console. If the connection ends, the program continues, and accepts
    /// another client. Older agents refuse the request as invalid.
    AttachRunning {
        /// The size of the client's terminal, or `None` without one. A program without a terminal
        /// ignores the size.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<TerminalSize>,
    },
}

/// A program to run in the guest.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    /// The program: a path, or a name to look up in `PATH`.
    pub program: String,
    /// The arguments, without the program name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<String>,
    /// Environment variables, in addition to those that the agent sets.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, String>,
    /// The working directory. The default is the home directory of the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    /// The user in the guest, as `USER` or `USER:GROUP`, each a name or an ID. The default is root.
    /// Agents of Kiln 1.0 accept only a user name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The terminal size, or `None` for a command without a terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<TerminalSize>,
}

/// The size of a terminal, in characters.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalSize {
    /// The number of lines.
    pub rows: u16,
    /// The number of characters per line.
    pub columns: u16,
}

/// The properties of a running program that determine what an attached client can do. Later
/// versions can add fields.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AttachedProgram {
    /// Whether the program has a terminal.
    #[serde(rename = "terminal")]
    pub has_terminal: bool,
    /// Whether the program can receive input.
    #[serde(rename = "input")]
    pub accepts_input: bool,
}

/// An event for a running command.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Control {
    /// A signal, by its Linux number from 1 to 31. The agent ends the command after any other
    /// number.
    Signal(u8),
    /// A new terminal size.
    Resize(TerminalSize),
}

/// A file, directory or link of a copy.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Entry {
    /// The path components relative to the root of the copy. The root itself has none.
    pub path: Vec<String>,
    /// The type.
    #[serde(flatten)]
    pub kind: EntryKind,
    /// The permission bits, as in `chmod`.
    pub mode: u32,
}

/// The type of an entry.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
#[non_exhaustive]
pub enum EntryKind {
    /// A regular file, whose content follows.
    File,
    /// A directory, whose entries follow.
    Directory,
    /// A symbolic link.
    Link {
        /// The target of the link.
        target: String,
    },
}

/// The result of a completed operation.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Ending {
    /// The exit code of the command. It is 0 for a completed copy.
    Exited(u8),
    /// The signal that terminated the command, by its Linux number.
    Signalled(u8),
}

/// The error of a failed operation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Refusal {
    /// The category of the error.
    pub reason: Reason,
    /// The error message for the user. [`FromGuest::read`] replaces its control characters, because
    /// the guest must not control the terminal in which a program prints the error.
    pub message: String,
}

impl Refusal {
    /// Returns the error with a replacement character for each control character.
    fn without_control_characters(self) -> Self {
        Self {
            message: self.message.replace(char::is_control, "\u{fffd}"),
            ..self
        }
    }
}

/// The categories of errors, for programs.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum Reason {
    /// The program, file, directory or user does not exist.
    NotFound,
    /// The permission is missing.
    NotPermitted,
    /// The request is unknown or invalid.
    InvalidRequest,
    /// No program in the guest listens on the port.
    PortClosed,
    /// The server has aborted the connection.
    ConnectionReset,
    /// The guest was not started from a container image, so it has no program to attach to.
    NoProgram,
    /// Another client is attached to the program.
    Busy,
    /// Any other error, including categories of newer agents.
    #[serde(other)]
    Failed,
}

/// Parses a JSON content.
fn parse<T: DeserializeOwned>(frame: &Frame) -> Result<T, ProtocolError> {
    let kind = frame.kind;
    serde_json::from_slice(&frame.content).map_err(|source| ProtocolError::Unreadable {
        kind,
        source: printable(source),
    })
}

/// Replaces the control characters in an error, which can contain text of the peer. The peer must
/// not control the terminal in which a program prints the error.
fn printable(error: serde_json::Error) -> serde_json::Error {
    let text = error.to_string();
    if text.contains(char::is_control) {
        serde::de::Error::custom(text.replace(char::is_control, "\u{fffd}"))
    } else {
        error
    }
}

/// Sends a message with a JSON content.
fn write_json(
    sink: &mut impl Write,
    kind: u8,
    content: &impl Serialize,
) -> Result<(), ProtocolError> {
    let bytes = serde_json::to_vec(content);
    let bytes = bytes.map_err(|source| ProtocolError::Unreadable { kind, source })?;
    frame::write(sink, kind, &bytes)
}
