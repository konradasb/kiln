//! Loading the missing memory of a restored guest before a fork.
//!
//! The pager thread loads memory on access, so each missing page must be accessed once. The size of
//! the memory that arrives with a page depends on its source. The files of a snapshot provide huge
//! pages. A memory server can provide any number of pages for each request.

use kiln_memory::{GuestMemory, MemoryError, MemoryState};
use kiln_snapshot::PAGE_SIZE;
use kiln_units::ByteSize;

/// The size of the memory that usually arrives after an access: a huge page.
const PIECE: ByteSize = ByteSize::from_mib(2);

/// The size of the memory that always arrives after an access.
const PAGE: ByteSize = ByteSize::from_bytes(PAGE_SIZE);

/// Loads all missing memory. The caller must then check the memory for a loss.
///
/// # Errors
///
/// Fails if a usable range is not in RAM, which is impossible.
pub(super) fn load(memory: &GuestMemory) -> Result<(), MemoryError> {
    read_each(memory, PIECE, || true)?;
    // An access to every page takes much longer, so it ends as soon as nothing is missing.
    let is_restoring = || matches!(memory.state(), MemoryState::Restoring { .. });
    read_each(memory, PAGE, is_restoring)
}

/// Reads one byte of each part of this size, for as long as `is_needed` returns `true`.
fn read_each(
    memory: &GuestMemory,
    size: ByteSize,
    is_needed: impl Fn() -> bool,
) -> Result<(), MemoryError> {
    for range in memory.usable_ranges() {
        let mut part = Some(range.start);
        let end = range.start.checked_add(range.size);
        while let Some(start) = part.filter(|start| Some(*start) < end) {
            if !is_needed() {
                return Ok(());
            }
            memory.read_bytes(start, &mut [0])?;
            part = start.checked_add(size);
        }
    }
    Ok(())
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::FileExt;
    use std::thread;
    use std::time::Duration;

    use kiln_memory::{Backing, RamRange};
    use kiln_memory_protocol::{Client, KilnMessage, ServerMessage};
    use kiln_paging::{ServedMemory, ServerSocket};
    use kiln_units::GuestAddress;
    use rustix::fs::{MemfdFlags, memfd_create};
    use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};

    use super::*;
    use crate::events::machine_events;
    use crate::machine::pager::Pager;
    use crate::machine::restored_memory::MissingMemory;

    /// The size of the memory.
    const SIZE: ByteSize = ByteSize::from_mib(6);

    /// Returns the content at the start of the page at this position.
    fn content(position: u64) -> u64 {
        position / PAGE_SIZE + 1
    }

    /// Answers each request with exactly the requested range.
    fn serve(mut client: Client) {
        let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
        file.set_len(SIZE.as_u64()).unwrap();
        for position in (0..SIZE.as_u64()).step_by(4096) {
            let content = content(position).to_ne_bytes();
            file.write_all_at(&content, position).unwrap();
        }
        client.greet().unwrap();
        let mut id = 0;
        while let Some(message) = client.receive().unwrap() {
            if let KilnMessage::Want(part) = message {
                id += 1;
                let provide = ServerMessage::Provide {
                    id,
                    position: part.position,
                    size: part.size,
                    offset: part.position,
                };
                client.send(&provide, Some(&file)).unwrap();
            }
        }
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn memory_from_a_server_that_provides_single_pages_is_loaded() {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: SIZE,
        };
        let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
        let flags = SocketFlags::CLOEXEC;
        let pair = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, flags, None);
        let (kiln, server) = pair.unwrap();
        let server = thread::spawn(move || serve(Client::from(server)));
        let socket = ServerSocket::Connection(kiln);
        let timeout = Duration::from_secs(20);
        let mut withheld = ServedMemory::connect(&memory, "web", socket, timeout).unwrap();
        withheld.withhold().unwrap();
        let (events, _receiver) = machine_events().unwrap();
        let pager = Pager::start(MissingMemory::Server(Box::new(withheld)), events).unwrap();

        load(&memory).unwrap();
        // From now on, missing pages contain zeros.
        drop(pager);
        server.join().unwrap();
        memory.check_content().unwrap();
        for position in (0..SIZE.as_u64()).step_by(4096) {
            let found: u64 = memory.read(GuestAddress::new(position)).unwrap();
            assert_eq!(found, content(position), "{position:#x}");
        }
    }
}
