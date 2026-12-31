//! The memory of a restored guest, parts of which may still be missing.

use std::os::fd::AsFd;
use std::sync::Arc;
use std::time::Duration;

use kiln_memory::{GuestMemory, MemoryError, PageUse};
use kiln_paging::{LazyMemory, Mapped, Progress, ServedMemory, ServerSocket, map_files};
use kiln_snapshot::{MemoryChain, PAGE_SIZE, SnapshotId, WorkingSet};
use kiln_spec::MemoryLoad;

use super::host_support::HostFeature;
use super::memory_layout::MemoryLayout;
use super::working_set::EarlyUse;
use crate::RestoreError;

/// The reason for an unknown working set of a guest that was not restored.
pub(crate) const NOT_RESTORED: &str = "the VM was not restored from a snapshot";

/// The memory of a restored guest.
#[derive(Debug)]
pub struct RestoredMemory {
    /// The memory.
    pub(super) memory: GuestMemory,
    /// The source of the missing pages, if there are any.
    pub(super) missing: Option<MissingMemory>,
    /// The snapshot, if there is one.
    pub(super) snapshot: Option<SnapshotId>,
    /// The working set, if it is known.
    pub(super) early_use: EarlyUse,
}

/// The source of missing pages.
#[derive(Debug)]
pub(super) enum MissingMemory {
    /// The files of the snapshot and its parents.
    Files(LazyMemory),
    /// A memory server.
    Server(Box<ServedMemory>),
}

impl RestoredMemory {
    /// Returns memory with this layout and the contents of a snapshot in files. If the host does
    /// not support a lazy load, all memory is loaded immediately. The pages in `working_set` are
    /// read ahead of the guest.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read, or if the host cannot provide the memory.
    pub fn from_files(
        layout: &MemoryLayout,
        snapshot: SnapshotId,
        files: MemoryChain,
        working_set: Option<WorkingSet>,
        load: MemoryLoad,
    ) -> Result<Self, MemoryError> {
        let memory = layout.allocate()?;
        memory.open_page_table();
        let load = layout.load(load);
        let (memory, missing) = match load {
            MemoryLoad::Eager => {
                read_all(&memory, &files)?;
                layout.prefault(&memory)?;
                (memory, None)
            }
            MemoryLoad::Lazy => map_or_withhold(layout, memory, files)?,
        };
        let early_use = match working_set {
            Some(working_set) => EarlyUse::Recorded(working_set),
            None if load == MemoryLoad::Lazy && missing.is_none() => track_uses(snapshot, &memory),
            None => EarlyUse::Unknown("its memory was read, and not mapped from the snapshot"),
        };
        Ok(Self {
            memory,
            missing: missing.map(MissingMemory::Files),
            snapshot: Some(snapshot),
            early_use,
        })
    }

    /// Returns memory that a stream has already filled with the contents of this snapshot.
    pub(crate) fn from_stream(memory: GuestMemory, snapshot: SnapshotId) -> Self {
        Self {
            memory,
            missing: None,
            snapshot: Some(snapshot),
            early_use: EarlyUse::Unknown("its memory was read from a stream"),
        }
    }

    /// Returns memory with this layout and the contents of a snapshot on the memory server at
    /// `socket`. `timeout` limits each wait for the server. The server receives
    /// `working_set`.
    ///
    /// # Errors
    ///
    /// Fails if the server does not provide the memory, if the host cannot allocate it, or if the
    /// operating system does not support such restores.
    pub(crate) fn from_server(
        layout: &MemoryLayout,
        snapshot: SnapshotId,
        socket: ServerSocket<'_>,
        timeout: Duration,
        working_set: Option<WorkingSet>,
        load: MemoryLoad,
    ) -> Result<Self, RestoreError> {
        HostFeature::MemoryServers.require()?;
        let memory = layout.allocate()?;
        memory.open_page_table();
        let mut served = ServedMemory::connect(&memory, &snapshot.to_string(), socket, timeout)?;
        if let Some(working_set) = &working_set {
            let pages = working_set.written.iter().chain(&working_set.read);
            served.expect(pages.map(|range| {
                range.start.saturating_mul(PAGE_SIZE)..range.end.saturating_mul(PAGE_SIZE)
            }));
        }
        let is_withheld = match layout.load(load) {
            MemoryLoad::Eager => false,
            MemoryLoad::Lazy => served.withhold().inspect_err(log_reason_for_wait).is_ok(),
        };
        if !is_withheld {
            served.provide_all()?;
            layout.prefault(&memory)?;
        }
        Ok(Self {
            memory,
            missing: is_withheld.then(|| MissingMemory::Server(Box::new(served))),
            snapshot: Some(snapshot),
            early_use: match working_set {
                Some(working_set) => EarlyUse::Recorded(working_set),
                None => EarlyUse::Unknown("its memory is from a memory server"),
            },
        })
    }
}

impl MissingMemory {
    /// Returns whether the thread that loads the pages connects to a socket of the host.
    pub(super) fn needs_host_sockets(&self) -> bool {
        match self {
            Self::Files(_) => false,
            Self::Server(memory) => memory.can_reconnect(),
        }
    }

    /// Returns the time limit of an access to missing memory, apart from that of a file.
    pub(super) fn timeout(&self) -> Duration {
        match self {
            Self::Files(_) => Duration::ZERO,
            Self::Server(memory) => memory.timeout(),
        }
    }

    /// Loads missing pages on access, until none is missing or `stop` is readable.
    ///
    /// # Errors
    ///
    /// Fails if a page cannot be loaded. The memory then records the loss, and the guest must be
    /// stopped before `self` is dropped.
    pub(super) fn provide_until(&mut self, stop: impl AsFd) -> Result<Progress, Arc<MemoryError>> {
        match self {
            Self::Files(memory) => memory.provide_until(stop),
            Self::Server(memory) => memory.provide_until(stop),
        }
    }
}

/// Maps the files as the guest memory, so that no page is missing. If this is not possible, returns
/// memory with this layout and the source for a lazy load. `memory` must be unused.
fn map_or_withhold(
    layout: &MemoryLayout,
    mut memory: GuestMemory,
    files: MemoryChain,
) -> Result<(GuestMemory, Option<LazyMemory>), MemoryError> {
    match map_files(&memory, &files) {
        Ok(Mapped::Whole) => return Ok((memory, None)),
        Ok(Mapped::TooManyParts) => {
            log::info!("the memory in the snapshots is too fragmented for a mapping");
        }
        Err(error) => {
            log::info!("cannot map the memory in the snapshot, so it is read instead: {error}");
            // Some of the files can be mapped, and must not be read to their own mappings.
            drop(memory);
            memory = layout.allocate()?;
            memory.open_page_table();
        }
    }
    let files = Arc::new(files);
    match LazyMemory::new(&memory, Arc::clone(&files)) {
        Ok(missing) => Ok((memory, Some(missing))),
        Err(error) => {
            log_reason_for_wait(&error);
            read_all(&memory, &files)?;
            Ok((memory, None))
        }
    }
}

/// Starts to track the working set of a guest whose memory is mapped from this snapshot.
fn track_uses(snapshot: SnapshotId, memory: &GuestMemory) -> EarlyUse {
    match PageUse::begin(memory) {
        Ok(page_use) => EarlyUse::Counted(snapshot, page_use),
        Err(error) => {
            log::debug!("cannot track the working set: {error}");
            EarlyUse::Unknown(
                "the host cannot count it, which requires Linux 6.7 and a mounted `/proc`",
            )
        }
    }
}

/// Reads the whole memory from the files. The files can also have the old content of blocks that
/// are not plugged, which would occupy host memory.
fn read_all(memory: &GuestMemory, files: &MemoryChain) -> Result<(), MemoryError> {
    let usable = memory.usable_parts().into_iter();
    memory.read_data_of_whole_files(usable.flat_map(|part| files.parts(part)))?;
    files
        .files()
        .try_for_each(|file| memory.check_whole_file(file))
}

/// Logs the reason why the guest does not start immediately.
fn log_reason_for_wait(error: &MemoryError) {
    log::info!("the guest starts after the load of all memory: {error}");
}

/// Memory without missing pages.
impl From<GuestMemory> for RestoredMemory {
    fn from(memory: GuestMemory) -> Self {
        Self {
            memory,
            missing: None,
            snapshot: None,
            early_use: EarlyUse::Unknown(NOT_RESTORED),
        }
    }
}

#[cfg(test)]
mod tests {
    use kiln_error_codes::ErrorCode;
    use kiln_memory::{Backing, RamRange, pluggable_range};
    use kiln_test_files::unlinked_file;
    use kiln_units::{ByteSize, GuestAddress};

    use super::*;

    #[test]
    fn only_plugged_blocks_are_read() {
        let size = ByteSize::from_mib(2);
        let boot = [RamRange {
            start: GuestAddress::new(0),
            size,
        }];
        let more = pluggable_range(&boot, size, size).unwrap();
        let memory = GuestMemory::with_pluggable(&boot, Some(more), Backing::Private).unwrap();
        let block = RamRange { size, ..more.range };
        let file = unlinked_file(&vec![7; 4 << 20]);
        file.set_len(memory.whole_file_size()).unwrap();
        let files = MemoryChain::new([], file);
        read_all(&memory, &files).unwrap();
        assert_eq!(memory.read::<u8>(boot[0].start).unwrap(), 7);
        memory.plug(block).unwrap();
        assert_eq!(memory.read::<u8>(block.start).unwrap(), 0);
        read_all(&memory, &files).unwrap();
        assert_eq!(memory.read::<u8>(block.start).unwrap(), 7);
    }

    #[test]
    fn a_file_that_is_truncated_during_the_load_is_an_error() {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_mib(2),
        };
        let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
        let file = unlinked_file(b"content");
        file.set_len(ram.size.as_u64()).unwrap();
        let files = MemoryChain::new([], file.try_clone().unwrap());
        read_all(&memory, &files).unwrap();
        // The missing data looks like a hole at the end.
        file.set_len(ram.size.as_u64() - 1).unwrap();
        let error = RestoreError::from(read_all(&memory, &files).unwrap_err());
        assert_eq!(error.code(), ErrorCode::SnapshotDamaged, "{error}");
    }
}
