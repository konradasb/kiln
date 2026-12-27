//! The messages of a memory server, which is an external program.

use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::sync::LazyLock;
use std::time::Duration;

use arbitrary::Arbitrary;
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_memory_protocol::{Client, Failure, Part, ServerMessage, VERSION};
use kiln_paging::{ServedMemory, ServerSocket};
use kiln_units::{ByteSize, GuestAddress};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::io::ioctl_fionbio;
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};

/// The page size.
const PAGE_SIZE: u64 = 4096;

/// The number of guest pages. The first RAM range is slightly larger than a huge page.
const PAGE_COUNT: u64 = 512 + 16 + 16;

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

/// The defect of an offer with an invalid size.
const TOO_LONG: u8 = 1;

/// The defect of an offer without a file.
const NO_FILE: u8 = 2;

/// An action of the server.
#[derive(Arbitrary, Debug)]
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
    let Some(acts) = crate::input::<Vec<Act>>(data) else {
        return;
    };
    let (kiln, server) = pair();
    let mut client = Client::from(server);
    let welcome = ServerMessage::Welcome { version: VERSION };
    client.send(&welcome, None).unwrap();
    let mut said = Vec::new();
    for act in &acts {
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
    check(&memory, &said, result.is_ok());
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
