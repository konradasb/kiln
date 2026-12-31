//! The transfer of guest memory between the memory and the connection, without a copy in between.
//!
//! Large parts of a memory are sent a MiB at a time. After the first pass, the changed pages are
//! often scattered, so a message and a system call transfer many of them.

use std::ops::{ControlFlow, Range};
use std::time::{Duration, Instant};

use kiln_memory::{GuestMemory, IoBuffers, PageRun};
use kiln_migration::{DepartingVm, MAX_PARTS, MAX_SILENCE};
use kiln_snapshot::PAGE_SIZE;
use kiln_units::ByteSize;

use super::MigrationConnection;
use crate::SnapshotError;

/// The size at which a message is complete. The other side is idle until a message arrives.
const MESSAGE_SIZE: ByteSize = ByteSize::from_mib(1);

/// The treatment of memory pages that contain only zeros.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ZeroPages {
    /// The pages are omitted, because the destination has never received them. After a long
    /// silence, the sender still names a few of them.
    Omitted,
    /// The pages are named, because the destination may have old content.
    Named,
}

/// The source of a transfer.
#[derive(Debug)]
pub(crate) struct MemorySender<'vm> {
    /// The connection.
    vm: &'vm mut DepartingVm<MigrationConnection, MigrationConnection>,
    /// The parts with content that have not been sent yet.
    content: Vec<Range<u64>>,
    /// The same parts as buffers.
    buffers: IoBuffers,
    /// The parts with zeros that have not been named yet.
    zeros: Vec<Range<u64>>,
    /// The time of the last message.
    last_message: Instant,
    /// The time after which a page of zeros is named that could be omitted.
    max_silence: Duration,
}

impl<'vm> MemorySender<'vm> {
    /// Sends parts of a memory. `goes_on` is called regularly with the size of the next piece, and
    /// stops the transfer by returning `false`.
    pub(crate) fn send(
        vm: &'vm mut DepartingVm<MigrationConnection, MigrationConnection>,
        memory: &GuestMemory,
        parts: Vec<Range<u64>>,
        zeros: ZeroPages,
        goes_on: impl FnMut(u64) -> bool,
    ) -> Result<ControlFlow<()>, SnapshotError> {
        Self::new(vm, memory, MAX_SILENCE).send_parts(memory, parts, zeros, goes_on)
    }

    /// Returns a sender for a memory.
    fn new(
        vm: &'vm mut DepartingVm<MigrationConnection, MigrationConnection>,
        memory: &GuestMemory,
        max_silence: Duration,
    ) -> Self {
        Self {
            vm,
            content: Vec::new(),
            buffers: IoBuffers::new(memory.clone()),
            zeros: Vec::new(),
            last_message: Instant::now(),
            max_silence,
        }
    }

    /// Does the work of [`Self::send`].
    fn send_parts(
        mut self,
        memory: &GuestMemory,
        parts: Vec<Range<u64>>,
        zeros: ZeroPages,
        goes_on: impl FnMut(u64) -> bool,
    ) -> Result<ControlFlow<()>, SnapshotError> {
        let visited = memory.visit_page_runs(parts, goes_on, |run| match (run, zeros) {
            (PageRun::Content(part), _) => self.add_content(part),
            (PageRun::Zeros(part), ZeroPages::Named) => self.add_zeros(part),
            (PageRun::Zeros(part), ZeroPages::Omitted) => self.omit_zeros(part),
        })?;
        // The next pass can contain the same pages, so nothing may remain.
        self.send_content()?;
        self.send_zeros()?;
        Ok(visited)
    }

    /// Adds a part with content.
    fn add_content(&mut self, part: Range<u64>) -> Result<(), SnapshotError> {
        self.buffers.push_part_of_whole_file(part.clone())?;
        self.content.push(part);
        if self.buffers.size() >= MESSAGE_SIZE || self.content.len() >= MAX_PARTS {
            self.send_content()?;
        }
        Ok(())
    }

    /// Adds a part with zeros.
    fn add_zeros(&mut self, part: Range<u64>) -> Result<(), SnapshotError> {
        self.zeros.push(part);
        if self.zeros.len() >= MAX_PARTS {
            self.send_zeros()?;
        }
        Ok(())
    }

    /// Omits a part with zeros. After a long silence, names its first page, so that the destination
    /// does not take the connection for broken.
    fn omit_zeros(&mut self, part: Range<u64>) -> Result<(), SnapshotError> {
        if self.last_message.elapsed() < self.max_silence {
            return Ok(());
        }
        let end = part.end.min(part.start.saturating_add(PAGE_SIZE));
        self.zeros.push(part.start..end);
        self.send_zeros()
    }

    /// Sends the parts with content.
    fn send_content(&mut self) -> Result<(), SnapshotError> {
        if !self.content.is_empty() {
            let buffers = &mut self.buffers;
            self.vm
                .send_memory(&self.content, |connection| connection.send(buffers))?;
            self.content.clear();
            self.last_message = Instant::now();
        }
        Ok(())
    }

    /// Names the parts with zeros.
    fn send_zeros(&mut self) -> Result<(), SnapshotError> {
        if !self.zeros.is_empty() {
            self.vm.send_zeros(&self.zeros)?;
            self.zeros.clear();
            self.last_message = Instant::now();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Read};
    use std::iter;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    use kiln_memory::{Backing, RamRange, pluggable_range};
    use kiln_migration::{ArrivingVm, Offer};
    use kiln_test_files::unlinked_file;
    use kiln_units::GuestAddress;

    use super::*;

    /// Returns the source of a migration whose destination has accepted the VM, and the connection
    /// of the destination.
    fn accepted_migration() -> (
        DepartingVm<MigrationConnection, MigrationConnection>,
        UnixStream,
    ) {
        let (source, destination) = UnixStream::pair().unwrap();
        let connection = destination.try_clone().unwrap();
        let accepted = thread::spawn(move || {
            let (mut vm, _) = ArrivingVm::receive(&connection, &connection).unwrap();
            vm.accept().unwrap();
        });
        let is_wanted = Arc::new(AtomicBool::new(true));
        let source = MigrationConnection::new(OwnedFd::from(source).into(), is_wanted).unwrap();
        let offer = Offer {
            outline: Vec::new(),
            counter_hz: None,
        };
        let vm = DepartingVm::offer(source.clone(), source, &offer).unwrap();
        accepted.join().unwrap();
        (vm, destination)
    }

    /// Returns the messages that have arrived after the first pass over 8 MiB of zeros, while the
    /// connection is still open.
    fn messages(max_silence: Duration) -> String {
        let size = ByteSize::from_mib(8);
        let ram = RamRange {
            start: GuestAddress::new(0),
            size,
        };
        let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
        let (mut vm, mut destination) = accepted_migration();
        let sender = MemorySender::new(&mut vm, &memory, max_silence);
        let parts = iter::once(0..size.as_u64()).collect();
        let sent = sender.send_parts(&memory, parts, ZeroPages::Omitted, |_| true);
        assert!(sent.unwrap().is_continue());

        destination.set_nonblocking(true).unwrap();
        let mut messages = Vec::new();
        let end = destination.read_to_end(&mut messages).unwrap_err();
        assert_eq!(end.kind(), ErrorKind::WouldBlock);
        String::from_utf8(messages).unwrap()
    }

    #[test]
    fn a_long_silence_ends_with_a_page_of_zeros() {
        assert_eq!(messages(Duration::MAX), "");
        // There is a run of zeros in each MiB.
        let messages = messages(Duration::ZERO);
        assert_eq!(messages.matches("zeros").count(), 8, "{messages}");
    }

    /// The private mapping of an unplugged block shows the content of the snapshot again.
    #[test]
    fn an_unplugged_block_of_a_restored_guest_is_not_sent() {
        let size = ByteSize::from_mib(2);
        let boot = [RamRange {
            start: GuestAddress::new(0),
            size,
        }];
        let more = pluggable_range(&boot, size, size).unwrap();
        let memory = GuestMemory::with_pluggable(&boot, Some(more), Backing::Private).unwrap();
        memory.open_page_table();
        let block = RamRange { size, ..more.range };
        memory.plug(block).unwrap();
        let file = unlinked_file(&vec![7; 4 << 20]);
        memory.map_whole_files([(&file, 0..4 << 20)]).unwrap();
        memory.unplug(block).unwrap();

        let (mut vm, mut destination) = accepted_migration();
        let received = thread::spawn(move || {
            let mut bytes = Vec::new();
            destination.read_to_end(&mut bytes).unwrap();
            bytes.len()
        });
        let parts = memory.parts_with_content();
        let sent = MemorySender::send(&mut vm, &memory, parts, ZeroPages::Omitted, |_| true);
        assert!(sent.unwrap().is_continue());
        drop(vm);
        // The messages about the content are small.
        assert!((2 << 20..3 << 20).contains(&received.join().unwrap()));
    }
}
