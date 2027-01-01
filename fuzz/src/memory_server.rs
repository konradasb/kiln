//! The messages of a memory server, which is an external program, and of its successors after
//! restarts.

use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::LazyLock;
use std::thread;
use std::time::Duration;

use arbitrary::{Arbitrary, Unstructured};
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_memory_protocol::{
    Client, FIRST_VERSION, Failure, KilnMessage, MemoryIdentity, MemoryServer, Part,
    RECONNECTION_VERSION, ServerMessage,
};
use kiln_paging::{ServedMemory, ServerSocket};
use kiln_test_files::TestDirectory;
use kiln_units::{ByteSize, GuestAddress};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::io::ioctl_fionbio;
use rustix::net::{
    AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket, socketpair,
};

use crate::reached::reached;

/// The page size.
const PAGE_SIZE: u64 = 4096;

/// The number of guest pages. The first RAM range is slightly larger than a huge page.
const PAGE_COUNT: u64 = 512 + 16 + 16;

/// The number of the last page.
const LAST_PAGE: u16 = 512 + 16 + 16 - 1;

/// The number of pages in the file from which the server offers ranges.
const FILE_PAGE_COUNT: u64 = 2 * PAGE_COUNT;

/// The guest memory, which has a gap.
const LAYOUT: [RamRange; 2] = [
    RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_kib((512 + 16) * 4),
    },
    RamRange {
        start: GuestAddress::new(1 << 32),
        size: ByteSize::from_kib(16 * 4),
    },
];

/// The file and its content. All pages differ from each other and from zeros.
static OFFERED: LazyLock<(File, Vec<u8>)> = LazyLock::new(|| {
    let words = (0..FILE_PAGE_COUNT * PAGE_SIZE / 8).map(|word| word * 0x0101 + 1);
    let content: Vec<_> = words.flat_map(u64::to_le_bytes).collect();
    let file = File::from(memfd_create("kiln-fuzz", MemfdFlags::CLOEXEC).unwrap());
    file.write_all_at(&content, 0).unwrap();
    (file, content)
});

/// The time that Kiln waits after it has processed all messages. The server stays connected,
/// because Kiln would otherwise stop before it accepts an offer.
const SILENCE: Duration = Duration::from_millis(1);

/// The same time if servers are restarted. Their thread needs a part of it.
const SILENCE_OF_THREAD: Duration = Duration::from_millis(5);

/// The defect of an offer with an invalid size.
const TOO_LONG: u8 = 1;

/// The defect of an offer without a file.
const NO_FILE: u8 = 2;

/// The input.
#[derive(Debug, Default)]
struct Input {
    /// The actions of the first server.
    acts: Vec<Act>,
    /// The servers that follow it. Without them, the first server does not end.
    later: Vec<Session>,
}

impl Arbitrary<'_> for Input {
    /// Takes the whole input for the actions of all servers.
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        let mut all = Self::default();
        while !input.is_empty() {
            if input.ratio(1, 16)? {
                all.later.push(Session {
                    welcome: input.arbitrary()?,
                    acts: Vec::new(),
                });
            } else {
                let current = all.later.last_mut().map(|session| &mut session.acts);
                let act = input.arbitrary()?;
                current.unwrap_or(&mut all.acts).push(act);
            }
        }
        Ok(all)
    }
}

/// The actions of a restarted server.
#[derive(Debug)]
struct Session {
    /// The answer to `hello`.
    welcome: Welcome,
    /// The later actions.
    acts: Vec<Act>,
}

/// The answer of a restarted server to `hello`.
#[derive(Debug)]
enum Welcome {
    /// The same memory.
    Same,
    /// Arbitrary values.
    Values(u32, Option<(u64, String)>),
    /// An arbitrary packet.
    Packet(Vec<u8>),
}

impl Arbitrary<'_> for Welcome {
    /// Chooses the valid answer in most cases.
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        Ok(match input.int_in_range(0..=7)? {
            0..=5 => Self::Same,
            6 => Self::Values(input.arbitrary()?, input.arbitrary()?),
            _ => Self::Packet(input.arbitrary()?),
        })
    }
}

impl Welcome {
    /// Returns the packet.
    fn packet(&self) -> Vec<u8> {
        let message = match self {
            Self::Same => same_memory(),
            Self::Values(version, memory) => ServerMessage::Welcome {
                version: *version,
                memory: memory
                    .clone()
                    .map(|(memory_bytes, identity)| MemoryIdentity {
                        memory_bytes,
                        identity,
                    }),
            },
            Self::Packet(packet) => return packet.clone(),
        };
        serde_json::to_vec(&message).unwrap()
    }
}

/// Returns the answer of a server that provides the memory of the first one.
fn same_memory() -> ServerMessage {
    ServerMessage::Welcome {
        version: RECONNECTION_VERSION,
        memory: Some(MemoryIdentity {
            memory_bytes: PAGE_COUNT * PAGE_SIZE,
            identity: "fuzz".to_owned(),
        }),
    }
}

/// An action of the server.
#[derive(Debug)]
enum Act {
    /// Sends a valid or almost valid offer.
    Provide {
        /// The ID of the offer.
        id: u8,
        /// The first page.
        page: u16,
        /// The number of pages.
        count: u16,
        /// The offset in the file, in bytes.
        offset: u32,
        /// The defect, which is usually none.
        flaw: u8,
    },
    /// Declares a range to be zeros.
    Zeros {
        /// The first page.
        page: u16,
        /// The number of pages.
        count: u16,
    },
    /// Sends a message with arbitrary numbers.
    Numbers(u64, u64, u64, u64),
    /// Reports a failure.
    Fail(String),
    /// Sends arbitrary bytes.
    Send(Vec<u8>, bool),
}

impl Arbitrary<'_> for Act {
    /// Chooses an action with one byte. Most messages are valid, because Kiln closes the connection
    /// after any other one.
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        Ok(match input.int_in_range(0..=31)? {
            0..=16 => Self::Provide {
                id: input.arbitrary()?,
                page: input.arbitrary()?,
                count: input.arbitrary()?,
                offset: input.arbitrary()?,
                flaw: input.int_in_range(0..=31)?,
            },
            // The memory is complete only if the ranges of all messages cover it.
            17..=20 => Self::Provide {
                id: input.arbitrary()?,
                page: 0,
                count: LAST_PAGE,
                offset: input.arbitrary()?,
                flaw: 0,
            },
            21..=28 => Self::Zeros {
                page: input.arbitrary()?,
                count: input.arbitrary()?,
            },
            29 => Self::Numbers(
                input.arbitrary()?,
                input.arbitrary()?,
                input.arbitrary()?,
                input.arbitrary()?,
            ),
            30 => Self::Fail(input.arbitrary()?),
            _ => Self::Send(input.arbitrary()?, input.arbitrary()?),
        })
    }
}

impl Act {
    /// Returns the packet, and whether a file is sent with it.
    fn packet(&self) -> (Vec<u8>, bool) {
        let positions = |page: u16, count: u16| {
            let page = u64::from(page) % PAGE_COUNT;
            let count = u64::from(count) % (PAGE_COUNT - page) + 1;
            (page * PAGE_SIZE, count * PAGE_SIZE)
        };
        let (message, has_file) = match *self {
            Self::Provide {
                id,
                page,
                count,
                offset,
                flaw,
            } => {
                let (position, size) = positions(page, count);
                let message = ServerMessage::Provide {
                    id: id.into(),
                    position,
                    size: if flaw == TOO_LONG { size + 1 } else { size },
                    offset: u64::from(offset) % (FILE_PAGE_COUNT * PAGE_SIZE),
                };
                (message, flaw != NO_FILE)
            }
            Self::Zeros { page, count } => {
                let (position, size) = positions(page, count);
                (ServerMessage::Zeros(Part { position, size }), false)
            }
            Self::Numbers(id, position, size, offset) => {
                let message = ServerMessage::Provide {
                    id,
                    position,
                    size,
                    offset,
                };
                (message, true)
            }
            Self::Fail(ref message) => {
                let message = message.clone();
                (ServerMessage::Failed(Failure { message }), false)
            }
            Self::Send(ref packet, has_file) => return (packet.clone(), has_file),
        };
        (serde_json::to_vec(&message).unwrap(), has_file)
    }
}

/// Runs arbitrary actions of a server. Each guest page has the offered content. A page is zeros if
/// the server declared it so, or if the transfer is incomplete.
pub fn memory_server(data: &[u8]) {
    let Some(Input { acts, later }) = crate::input(data) else {
        return;
    };
    if later.is_empty() {
        one_server(&acts);
    } else {
        restarted_servers(&acts, &later);
    }
}

/// Runs the actions of one server that stays connected.
fn one_server(acts: &[Act]) {
    let (kiln, server) = pair();
    let mut client = Client::from(server);
    let welcome = ServerMessage::Welcome {
        version: FIRST_VERSION,
        memory: None,
    };
    client.send(&welcome, None).unwrap();
    let mut said = Vec::new();
    for act in acts {
        let (packet, has_file) = act.packet();
        let sent = client.send_packet(&packet, has_file.then_some(&OFFERED.0));
        if let Err(error) = sent {
            // Kiln has not received any message yet, so the socket is full.
            assert_eq!(error.kind(), ErrorKind::WouldBlock);
            break;
        }
        said.extend(serde_json::from_slice::<ServerMessage>(&packet));
    }

    let memory = GuestMemory::new(&LAYOUT, Backing::Private).unwrap();
    let agreed = ServedMemory::connect(&memory, "fuzz", ServerSocket::Connection(kiln), SILENCE);
    let result = agreed.unwrap().provide_all();
    if result.is_ok() {
        reached("a complete memory");
    }
    check(&memory, &said, result.is_ok());
}

/// Runs the actions of consecutive servers, each of which ends after them. Only messages after a
/// valid answer to `hello` have an effect.
fn restarted_servers(first: &[Act], later: &[Session]) {
    let directory = TestDirectory::new("fuzz");
    let path = directory.join("socket");
    let server = MemoryServer::listen(&path).unwrap();
    let memory = GuestMemory::new(&LAYOUT, Backing::Private).unwrap();
    let (said, is_complete) = thread::scope(|scope| {
        let servers = scope.spawn(|| {
            let mut said = Vec::new();
            let first = [(serde_json::to_vec(&same_memory()).unwrap(), first)];
            let later = later
                .iter()
                .map(|session| (session.welcome.packet(), session.acts.as_slice()));
            for (welcome, acts) in first.into_iter().chain(later) {
                let mut client = server.accept().unwrap();
                if !matches!(client.receive(), Ok(Some(KilnMessage::Hello { .. }))) {
                    break;
                }
                let is_valid = serde_json::from_slice(&welcome).ok() == Some(same_memory());
                let messages = act_and_wait(&mut client, &welcome, acts);
                if is_valid {
                    said.extend(messages);
                }
            }
            drop(server);
            said
        });
        let socket = ServerSocket::Path(&path);
        let agreed = ServedMemory::connect(&memory, "fuzz", socket, SILENCE_OF_THREAD);
        let result = agreed.and_then(|mut served| served.provide_all());
        end_wait(&path);
        (servers.join().unwrap(), result.is_ok())
    });
    if is_complete {
        reached("a complete memory with restarts");
    }
    check(&memory, &said, is_complete);
}

/// Sends the answer to `hello` and performs the actions. Then waits until Kiln has used an offer or
/// closes the connection. Returns the valid messages.
fn act_and_wait(client: &mut Client, welcome: &[u8], acts: &[Act]) -> Vec<ServerMessage> {
    let mut said = Vec::new();
    let mut is_connected = client.send_packet(welcome, None).is_ok();
    for act in acts {
        let (packet, has_file) = act.packet();
        // Kiln closes the connection after an invalid message.
        is_connected &= client
            .send_packet(&packet, has_file.then_some(&OFFERED.0))
            .is_ok();
        said.extend(serde_json::from_slice::<ServerMessage>(&packet));
    }
    while is_connected {
        let message = client.receive().unwrap();
        is_connected = !matches!(message, None | Some(KilnMessage::Taken { .. }));
    }
    said
}

/// Ends the wait of a server for the next connection, if it is waiting.
fn end_wait(path: &Path) {
    let client = socket(AddressFamily::UNIX, SocketType::SEQPACKET, None).unwrap();
    // This fails if all servers have ended.
    let _ = connect(&client, &SocketAddrUnix::new(path).unwrap());
}

/// Returns two connected non-blocking sockets.
fn pair() -> (OwnedFd, OwnedFd) {
    let (family, kind) = (AddressFamily::UNIX, SocketType::SEQPACKET);
    let (one, other) = socketpair(family, kind, SocketFlags::CLOEXEC, None).unwrap();
    ioctl_fionbio(&one, true).unwrap();
    ioctl_fionbio(&other, true).unwrap();
    (one, other)
}

/// Checks the content of each page.
fn check(memory: &GuestMemory, said: &[ServerMessage], is_complete: bool) {
    let zeros = vec![0; 4096];
    let mut content = zeros.clone();
    for page in 0..PAGE_COUNT {
        let here = page * PAGE_SIZE;
        let range = memory.parts_of_whole_file(here..here + PAGE_SIZE).next();
        memory
            .read_bytes(range.unwrap().start, &mut content)
            .unwrap();
        let is_there = said.iter().any(|message| match *message {
            ServerMessage::Zeros(Part { position, size }) => {
                has(position, size, here) && content == zeros
            }
            ServerMessage::Provide {
                position,
                size,
                offset,
                ..
            } => {
                let start = offset.checked_add(here.wrapping_sub(position));
                let start = start.and_then(|start| usize::try_from(start).ok());
                let offered = start.and_then(|start| OFFERED.1.get(start..));
                let offered = offered.unwrap_or_default();
                // If the file ends within the page, the rest of the page is never visible.
                let count = offered.len().min(content.len());
                let (read, rest) = content.split_at(count);
                has(position, size, here)
                    && read == &offered[..count]
                    && (rest.is_empty() || (!is_complete && *rest == zeros[count..]))
            }
            _ => false,
        });
        let is_untouched = !is_complete && content == zeros;
        assert!(
            is_there || is_untouched,
            "page {page} has the wrong content"
        );
    }
}

/// Returns whether a range contains a position.
fn has(position: u64, size: u64, here: u64) -> bool {
    here.checked_sub(position)
        .is_some_and(|offset| offset < size)
}
