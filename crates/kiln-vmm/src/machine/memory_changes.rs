//! The changes of the guest memory since a snapshot.
//!
//! The hypervisor and Kiln each log their writes, and clear the log when it is read. A snapshot may
//! fail or be cancelled after that. This module therefore keeps the changes until a snapshot
//! contains them.

use kiln_hypervisor::{HypervisorError, Vm, WrittenPageRecorder};
use kiln_memory::GuestMemory;
use kiln_snapshot::{PAGE_SIZE, PageSet, SnapshotId};

/// The changes of the guest memory since a snapshot.
#[derive(Debug)]
pub(super) struct MemoryChanges {
    /// The snapshot.
    since: SnapshotId,
    /// The known changed pages. The logs may contain more, until
    /// [`Parts::take_logged_pages`](super::Parts::take_logged_pages).
    pages: PageSet,
}

impl MemoryChanges {
    /// Starts tracking. The memory must be identical to the snapshot, and must not change until
    /// this method returns.
    ///
    /// The guest is slower from now on: the first write to each page after a snapshot causes an
    /// exit, and the memory has no huge pages.
    pub(super) fn since(
        snapshot: SnapshotId,
        vm: &dyn Vm,
        memory: &GuestMemory,
    ) -> Result<Self, HypervisorError> {
        memory.track_written_pages();
        // Older entries of the log are not changes since the snapshot.
        let _ = memory.take_written_pages();
        written_page_recorder(vm)?.track_written_pages()?;
        Ok(Self {
            since: snapshot,
            pages: PageSet::new(memory.whole_file_size() / PAGE_SIZE),
        })
    }

    /// Returns the snapshot.
    pub(super) fn snapshot(&self) -> SnapshotId {
        self.since
    }

    /// Returns the known changed pages.
    pub(super) fn pages(&self) -> &PageSet {
        &self.pages
    }

    /// Adds the changes since a later snapshot that has failed. The next snapshot has the same
    /// parent as before.
    pub(super) fn add_later(&mut self, later: &Self) {
        self.pages.insert_all(&later.pages);
    }

    /// Adds pages that a caller of [`take_written_pages`] has received.
    pub(super) fn add(&mut self, pages: &PageSet) {
        self.pages.insert_all(pages);
    }
}

/// Returns the hypervisor's record of the pages that the guest writes.
///
/// # Errors
///
/// Fails if the hypervisor has no such record.
pub(super) fn written_page_recorder(
    vm: &dyn Vm,
) -> Result<&dyn WrittenPageRecorder, HypervisorError> {
    let recorder = vm.written_page_recorder();
    recorder.ok_or(HypervisorError::MissingCapability {
        capability: "a record of written pages",
    })
}

/// Returns the pages that the guest and Kiln have written since the last call. On failure, some of
/// these pages may be lost.
pub(super) fn take_written_pages(
    vm: &dyn Vm,
    memory: &GuestMemory,
) -> Result<PageSet, HypervisorError> {
    let mut pages = PageSet::new(memory.whole_file_size() / PAGE_SIZE);
    let by_guest = written_page_recorder(vm)?.take_written_pages()?;
    for written in by_guest.into_iter().chain(memory.take_written_pages()) {
        if let Some(position) = memory.position_in_whole_file(written.range.start) {
            pages.insert_bitmap(position / PAGE_SIZE, &written.pages);
        }
    }
    Ok(pages)
}
