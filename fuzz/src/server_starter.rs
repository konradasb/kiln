//! The process that starts the file servers of a VM and of its forks, with arbitrary messages.

use std::fs::{File, OpenOptions};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;

use arbitrary::{Arbitrary, Result, Unstructured};
use kiln_file_server::SimulatedStarter;
use kiln_unix_socket::send_with_files;
use rustix::fs::OFlags;

/// The limit of open files. With a much lower one, the requests of a single fork could prevent
/// connections of others.
const OPEN_FILES: usize = 700;

/// The maximum number of connections and servers. The starter reserves the other files.
const MAX_FILES: usize = OPEN_FILES - 264;

/// The maximum number of connections.
const MAX_CONNECTIONS: usize = MAX_FILES - 120;

/// The first VM connects its child with this message.
const CONNECTION: [u8; 3] = [0; 3];

/// The first VM requests a server for a read-only directory with this message.
const REQUEST: [u8; 3] = [1, 0, 0];

/// An action of a fork that an attacker controls, and of its descendants. Each connection is chosen
/// from those that they have.
#[derive(Debug)]
enum Step {
    /// Requests this number of servers with valid messages.
    Request(u8, u8),
    /// Connects this number of descendants.
    Connect(u8, u8),
    /// Sends any message with any files. An incomplete message has fewer bytes.
    Send {
        /// The connection.
        connection: u8,
        /// The message.
        message: [u8; 3],
        /// The number of its bytes that are sent.
        size: usize,
        /// The attached files.
        files: Vec<PassedFile>,
    },
    /// Passes the near end of a connection as that of a new VM. The starter then has both ends.
    PassConnection(u8, u8),
    /// Closes a connection.
    Close(u8),
    /// The oldest server exits.
    EndServer,
}

/// A file in a message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PassedFile {
    /// A directory that is open for reading.
    ReadOnlyDirectory,
    /// A directory that is open for reading and appending.
    WritableDirectory,
    /// A socket.
    Socket,
    /// A file that is neither a directory nor a socket.
    Device,
}

impl Arbitrary<'_> for Step {
    /// Chooses an action with one byte. The derived implementation takes four.
    fn arbitrary(bytes: &mut Unstructured<'_>) -> Result<Self> {
        Ok(match bytes.int_in_range(0..=7)? {
            0 | 1 => Self::Request(bytes.arbitrary()?, bytes.arbitrary()?),
            2 => Self::Connect(bytes.arbitrary()?, bytes.arbitrary()?),
            3 | 4 => Self::Send {
                connection: bytes.arbitrary()?,
                // Two thirds are valid requests, apart from their files.
                message: match bytes.int_in_range(0..=11_u8)? {
                    choice @ 0..8 => [1, choice & 1, (choice >> 1) & 1],
                    _ => [
                        bytes.int_in_range(0..=2)?,
                        bytes.int_in_range(0..=2)?,
                        bytes.int_in_range(0..=2)?,
                    ],
                },
                size: 3 - bytes.int_in_range(0..=7_usize)?.saturating_sub(4),
                files: match bytes.int_in_range(0..=2)? {
                    0 | 1 => vec![bytes.arbitrary()?, PassedFile::Socket],
                    _ => (0..bytes.int_in_range(0..=3)?)
                        .map(|_| bytes.arbitrary())
                        .collect::<Result<_>>()?,
                },
            },
            5 => Self::PassConnection(bytes.arbitrary()?, bytes.arbitrary()?),
            6 => Self::Close(bytes.arbitrary()?),
            _ => Self::EndServer,
        })
    }
}

impl Arbitrary<'_> for PassedFile {
    fn arbitrary(bytes: &mut Unstructured<'_>) -> Result<Self> {
        Ok(match bytes.int_in_range(0..=3)? {
            0 => Self::ReadOnlyDirectory,
            1 => Self::Socket,
            2 => Self::WritableDirectory,
            _ => Self::Device,
        })
    }
}

impl PassedFile {
    /// Opens the file.
    fn open(self) -> OwnedFd {
        match self {
            Self::ReadOnlyDirectory => File::open("/").unwrap().into(),
            Self::WritableDirectory => {
                let flags = i32::try_from(OFlags::APPEND.bits()).unwrap();
                let mut options = OpenOptions::new();
                options.read(true).custom_flags(flags);
                options.open("/").unwrap().into()
            }
            Self::Socket => UnixStream::pair().unwrap().0.into(),
            Self::Device => File::open("/dev/null").unwrap().into(),
        }
    }
}

/// Returns whether a message with files requests a server for a directory that is open for the
/// access of the guest.
fn is_request(message: &[u8], files: &[PassedFile]) -> bool {
    let directory = match message {
        [1, 0, 0 | 1] => PassedFile::ReadOnlyDirectory,
        [1, 1, 0 | 1] => PassedFile::WritableDirectory,
        _ => return false,
    };
    files.len() == 2 && files.first() == Some(&directory)
}

/// The starter and its VMs.
struct Host {
    /// The starter.
    starter: SimulatedStarter,
    /// The connection of the first VM, which follows the protocol.
    first: UnixStream,
    /// The connections of the attacker.
    hostile: Vec<UnixStream>,
}

impl Host {
    /// Starts a starter and connects one fork.
    fn new() -> Self {
        let (starter, first) = SimulatedStarter::new(OPEN_FILES).unwrap();
        let mut host = Self {
            starter,
            first,
            hostile: Vec::new(),
        };
        host.hostile = vec![host.connect(None)];
        host
    }

    /// Returns the connection with this number, or that of the first VM.
    fn connection(&self, number: Option<u8>) -> Option<&UnixStream> {
        let Some(number) = number else {
            return Some(&self.first);
        };
        let index = usize::from(number).checked_rem(self.hostile.len())?;
        self.hostile.get(index)
    }

    /// Sends a message and lets the starter handle it. Returns the number of servers that the
    /// starter has started.
    fn send(&mut self, number: Option<u8>, message: &[u8], files: &[OwnedFd]) -> usize {
        let before = self.starter.server_count();
        if let Some(connection) = self.connection(number) {
            let files: Vec<_> = files.iter().map(AsFd::as_fd).collect();
            // The starter closes the connection after an invalid message.
            let _ = send_with_files(connection, message, &files);
        }
        self.serve();
        self.starter.server_count() - before
    }

    /// Connects a new VM, and returns its connection. The starter may refuse it.
    fn connect(&mut self, number: Option<u8>) -> UnixStream {
        let (near, far) = UnixStream::pair().unwrap();
        assert_eq!(self.send(number, &CONNECTION, &[far.into()]), 0);
        near
    }

    /// Requests a server for a read-only directory. Returns the number of started servers.
    fn request(&mut self, number: Option<u8>) -> usize {
        let files = [PassedFile::ReadOnlyDirectory, PassedFile::Socket];
        self.send(number, &REQUEST, &files.map(PassedFile::open))
    }

    /// Lets the starter handle all messages, and checks its limits.
    fn serve(&mut self) {
        self.starter.serve().unwrap();
        let connections = self.starter.connection_count();
        assert!(connections >= 1, "the first VM has lost its connection");
        assert!(connections <= MAX_CONNECTIONS);
        assert!(connections + self.starter.server_count() <= MAX_FILES);
    }

    /// Closes the connection of the attacker with this number.
    fn close(&mut self, number: u8) {
        if let Some(index) = usize::from(number).checked_rem(self.hostile.len()) {
            self.hostile.swap_remove(index);
        }
        self.serve();
    }

    /// Performs an action of the attacker.
    fn perform(&mut self, step: &Step) {
        match step {
            Step::Request(number, count) => {
                for _ in 0..*count {
                    assert!(self.request(Some(*number)) <= 1);
                }
            }
            Step::Connect(number, count) => {
                for _ in 0..*count {
                    let before = self.starter.connection_count();
                    let connection = self.connect(Some(*number));
                    // A refused connection would only occupy a file of this process.
                    if self.starter.connection_count() > before {
                        self.hostile.push(connection);
                    }
                }
            }
            Step::Send {
                connection,
                message,
                size,
                files,
            } => {
                let message = &message[..*size];
                let open: Vec<_> = files.iter().map(|file| file.open()).collect();
                let before = self.starter.connection_count();
                let started = self.send(Some(*connection), message, &open);
                assert!(started <= usize::from(is_request(message, files)));
                if self.starter.connection_count() < before {
                    self.close(*connection);
                }
            }
            Step::PassConnection(number, passed) => {
                let passed = self.connection(Some(*passed));
                let passed = passed.map(|passed| passed.try_clone().unwrap().into());
                assert_eq!(self.send(Some(*number), &CONNECTION, passed.as_slice()), 0);
            }
            Step::Close(number) => self.close(*number),
            Step::EndServer => {
                let expected = self.starter.server_count().saturating_sub(1);
                self.starter.end_server();
                self.serve();
                assert_eq!(self.starter.server_count(), expected);
            }
        }
    }
}

/// Sends arbitrary messages from a fork and its descendants. Only a valid request starts a server,
/// and the limits always apply. The first VM can then still start a server and connect a new fork,
/// whose requests work too.
pub fn server_starter(data: &[u8]) {
    let Some(steps) = crate::input::<Vec<Step>>(data) else {
        return;
    };
    let mut host = Host::new();
    for step in &steps {
        host.perform(step);
    }
    assert_eq!(host.request(None), 1, "the first VM gets no server");
    let fork = host.connect(None);
    host.hostile = vec![fork];
    host.serve();
    assert_eq!(host.request(Some(0)), 1, "a new fork gets no server");
}
