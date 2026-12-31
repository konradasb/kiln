//! Copies of the guest memory for a snapshot while the guest is running, which reduce the pause to
//! the most recent writes.
//!
//! The host logs all writes to the memory from the start of the first pass. Each further pass
//! copies the pages that were written during the previous one. The copy ends when few pages are
//! left, or when a pass does not reduce their number enough: a guest may write as fast as the host
//! copies.
//!
//! A migration can also copy the overlays of disks. Each pass then contains the sectors that were
//! written during the previous one, too.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kiln_memory::GuestMemory;
use kiln_memory_hotplug::HeldBlocks;
use kiln_snapshot::{PAGE_SIZE, PageSet, SnapshotId};

use super::Parts;
use super::overlay_copies::OverlayCopies;
use crate::migration::OverlayPass;
use crate::snapshot::{MemoryPass, PassPages, SnapshotError, SnapshotTarget, random_snapshot_id};

/// The number of remaining bytes at which the machine is paused. Copying them takes about one
/// millisecond.
const REMAINDER: u64 = 1 << 20;

/// The maximum number of passes while the guest is running.
const MAX_PASSES: u32 = 5;

/// The maximum number of passes of a migration. A network is slower than local memory, so the
/// guest writes more during each pass.
const MAX_MIGRATION_PASSES: u32 = 30;

/// A copy of the memory in progress while the guest is running.
#[derive(Debug)]
pub(crate) struct LiveCopy {
    /// The ID of the future snapshot.
    id: SnapshotId,
    /// The target of the snapshot.
    target: Arc<SnapshotTarget>,
    /// Whether the snapshot is still wanted. A cancellation clears this flag.
    is_wanted: Arc<AtomicBool>,
    /// The number of passes that have started.
    pass_count: u32,
    /// The number of bytes that the first pass has copied.
    copied: u64,
    /// The known pages that were written after their copy.
    written: PageSet,
    /// The overlays that a migration copies.
    overlays: OverlayCopies,
    /// The plugged memory of a VM that migrates, which the destination already knows.
    _held_memory: Option<HeldBlocks>,
}

/// The next step of a copy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LiveCopyStep {
    /// Another pass has started.
    Pass,
    /// The machine must be brought to rest for the remaining pages.
    Rest,
}

impl Parts {
    /// Starts to copy the memory of a running guest. Returns `None` if this has no
    /// advantage: for a stream, if little has changed since the parent snapshot, or for a file if
    /// the host supports copy-on-write copies of the memory. Also returns `None` if the hypervisor
    /// cannot log the writes of the guest, or if the log would lack the writes of a device: a PCI
    /// device of the host, or a vhost-user device whose back end cannot log them.
    ///
    /// The event [`MemoryCopied`](crate::MachineEvent::MemoryCopied) reports the end of each pass.
    /// The vCPUs must be paused during this call if some of the memory is missing.
    ///
    /// # Errors
    ///
    /// Fails if the changes since the parent of the target are unknown, or if the host or the back
    /// end of a device does not start its log.
    pub(crate) fn begin_live_copy(
        &mut self,
        target: &Arc<SnapshotTarget>,
    ) -> Result<Option<LiveCopy>, SnapshotError> {
        if let Some(parent) = target.parent() {
            self.check_parent(parent)?;
        }
        let is_migration = matches!(&**target, SnapshotTarget::Migration(_));
        if !is_migration && (target.memory_file().is_none() || GuestMemory::HAS_FROZEN_COPIES) {
            return Ok(None);
        }
        if self.board.vm.written_page_recorder().is_none() {
            return Ok(None);
        }
        if !self.io_devices.back_ends_can_log() || !self.spec.host_devices.is_empty() {
            return Ok(None);
        }
        let id = random_snapshot_id()?;
        let overlays = OverlayCopies::begin(self, target)?;
        self.start_write_log()?;
        let pages = match (target.parent(), &self.changes) {
            (Some(_), Some(changes)) if size_of_pages(changes.pages()) <= REMAINDER => {
                return Ok(None);
            }
            (Some(_), Some(changes)) => PassPages::Changed(changes.pages().clone()),
            _ => PassPages::All,
        };
        let mut copy = LiveCopy {
            id,
            target: Arc::clone(target),
            is_wanted: target.new_flag(),
            pass_count: 0,
            copied: 0,
            written: PageSet::new(self.board.memory().whole_file_size() / PAGE_SIZE),
            overlays,
            _held_memory: is_migration.then(|| self.memory_devices.hold()).flatten(),
        };
        copy.begin_pass(self, pages);
        Ok(Some(copy))
    }
}

impl LiveCopy {
    /// Returns the ID of the future snapshot.
    pub(crate) fn id(&self) -> SnapshotId {
        self.id
    }

    /// Returns the target of the snapshot.
    pub(crate) fn target(&self) -> &Arc<SnapshotTarget> {
        &self.target
    }

    /// Returns the flag that a cancellation clears.
    pub(crate) fn is_wanted(&self) -> &Arc<AtomicBool> {
        &self.is_wanted
    }

    /// Returns the size of the first pass in bytes.
    pub(crate) fn copied(&self) -> u64 {
        self.copied
    }

    /// Returns the pages that were written after their copy. The machine must be at rest, and
    /// `last` must contain the last pages from the log.
    pub(super) fn into_remaining_pages(mut self, last: &PageSet) -> PageSet {
        self.written.insert_all(last);
        self.written
    }

    /// Returns the last pass over the overlays. The machine must be at rest.
    pub(super) fn last_overlay_passes(&mut self) -> Vec<OverlayPass> {
        self.overlays.note_written();
        self.overlays.begin_pass()
    }

    /// Continues after a pass that has copied this many bytes. The guest may be running.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot report the written pages, or if the pause for the rest of a
    /// migration would be too long.
    pub(crate) fn go_on(
        &mut self,
        parts: &mut Parts,
        copied: u64,
    ) -> Result<LiveCopyStep, SnapshotError> {
        if self.pass_count == 1 {
            self.copied = copied;
        }
        let written = parts.take_logged_pages()?;
        self.written.insert_all(&written);
        self.overlays.note_written();
        let memory_left = size_of_pages(&self.written);
        let overlays_left = self.overlays.remaining();
        let left = memory_left.saturating_add(overlays_left);
        let is_effective = left.saturating_mul(2) <= copied;
        let (max_passes, migration) = match &*self.target {
            SnapshotTarget::Migration(migration) => (MAX_MIGRATION_PASSES, Some(migration)),
            _ => (MAX_PASSES, None),
        };
        // The storage of the destination may need longer for a sync than the pause may last. It
        // is faster after a smaller pass.
        let checked = migration.map_or(Ok(()), |migration| {
            migration.check_pause(memory_left, overlays_left)
        });
        let is_complete = left <= REMAINDER && checked.is_ok();
        if is_complete || !is_effective || self.pass_count >= max_passes {
            return checked.map(|()| LiveCopyStep::Rest);
        }
        let none = PageSet::new(parts.board.memory().whole_file_size() / PAGE_SIZE);
        let pages = std::mem::replace(&mut self.written, none);
        self.begin_pass(parts, PassPages::Again(pages));
        Ok(LiveCopyStep::Pass)
    }

    /// Requests a copy of these pages and of the remaining sectors from the loader thread.
    fn begin_pass(&mut self, parts: &Parts, pages: PassPages) {
        self.pass_count = self.pass_count.saturating_add(1);
        let overlays = self.overlays.begin_pass();
        let other_disks = match &*self.target {
            SnapshotTarget::Migration(_) => {
                let mut disks = parts.other_disks(&self.target);
                disks.extend(parts.layers_below(&self.target));
                disks
            }
            _ => Vec::new(),
        };
        parts.loader.copy_memory(MemoryPass {
            id: self.id,
            target: Arc::clone(&self.target),
            memory: parts.board.memory().clone(),
            pages,
            overlays,
            other_disks,
            is_wanted: Arc::clone(&self.is_wanted),
        });
    }

    /// Cancels the copy without waiting. The next incremental snapshot is still complete, because
    /// the machine has kept all logged changes. `parts` is the machine, unless it no longer exists.
    pub(crate) fn cancel(self, parts: Option<&Parts>) {
        self.is_wanted.store(false, Ordering::Release);
        if let Some(parts) = parts {
            parts.end_write_log();
        }
    }
}

/// Returns the size of these pages in bytes.
fn size_of_pages(pages: &PageSet) -> u64 {
    pages.count().saturating_mul(PAGE_SIZE)
}
