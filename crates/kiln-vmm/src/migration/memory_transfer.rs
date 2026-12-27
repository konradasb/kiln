//! The transfer of guest memory between the memory and the connection, without a copy in between.
//!
//! Large parts of a memory are sent a MiB at a time. After the first pass, the changed pages are
//! often scattered, so a message and a system call transfer many of them.

use std::ops::{ControlFlow, Range};

use kiln_memory::{GuestMemory, IoBuffers, PageRun};
use kiln_migration::{DepartingVm, MAX_MEMORY_PARTS};
use kiln_units::ByteSize;

use super::MigrationConnection;
use crate::SnapshotError;

/// The size at which a message is complete. The other side is idle until a message arrives.
const MESSAGE_SIZE: ByteSize = ByteSize::from_mib(1);

/// The treatment of memory pages that contain only zeros.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ZeroPages {
    /// The pages are omitted, because the destination has never received them.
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
        let mut sender = Self {
            vm,
            content: Vec::new(),
            buffers: IoBuffers::new(memory.clone()),
            zeros: Vec::new(),
        };
        let visited = memory.visit_page_runs(parts, goes_on, |run| match (run, zeros) {
            (PageRun::Content(part), _) => sender.add_content(part),
            (PageRun::Zeros(part), ZeroPages::Named) => sender.add_zeros(part),
            (PageRun::Zeros(_), ZeroPages::Omitted) => Ok(()),
        })?;
        // The next pass can contain the same pages, so nothing may remain.
        sender.send_content()?;
        sender.send_zeros()?;
        Ok(visited)
    }

    /// Adds a part with content.
    fn add_content(&mut self, part: Range<u64>) -> Result<(), SnapshotError> {
        self.buffers.push_part_of_whole_file(part.clone())?;
        self.content.push(part);
        if self.buffers.size() >= MESSAGE_SIZE || self.content.len() >= MAX_MEMORY_PARTS {
            self.send_content()?;
        }
        Ok(())
    }

    /// Adds a part with zeros.
    fn add_zeros(&mut self, part: Range<u64>) -> Result<(), SnapshotError> {
        self.zeros.push(part);
        if self.zeros.len() >= MAX_MEMORY_PARTS {
            self.send_zeros()?;
        }
        Ok(())
    }

    /// Sends the parts with content.
    fn send_content(&mut self) -> Result<(), SnapshotError> {
        if !self.content.is_empty() {
            let buffers = &mut self.buffers;
            self.vm
                .send_memory(&self.content, |connection| connection.send(buffers))?;
            self.content.clear();
        }
        Ok(())
    }

    /// Names the parts with zeros.
    fn send_zeros(&mut self) -> Result<(), SnapshotError> {
        if !self.zeros.is_empty() {
            self.vm.send_zeros(&self.zeros)?;
            self.zeros.clear();
        }
        Ok(())
    }
}
