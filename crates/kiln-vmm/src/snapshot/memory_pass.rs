//! A copy of the guest memory while the guest is running.
//!
//! The guest changes its memory during the copy, so the file contains a mixture of old and new
//! pages after a pass. The host logs the pages that are written after the start of the pass. The
//! next pass copies these pages again. The last ones are copied while the machine is at rest.
//!
//! For a migration, a pass can also contain sectors of overlays. It then makes the other disks
//! durable, because the destination opens the same files. The pause needs to wait only for the last
//! writes of the guest.

use std::iter;
use std::ops::{ControlFlow, Range};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use kiln_memory::{FilePlace, GuestMemory, JointSync, fill_small_gaps};
use kiln_migration::DepartingVm;
use kiln_snapshot::{PAGE_SIZE, PageSet, SnapshotId};

use super::job::{OtherDisk, not_written, positions_of, size_of};
use super::progress::ProgressCount;
use super::{SnapshotError, SnapshotFile, SnapshotTarget};
use crate::events::EventSender;
use crate::migration::{MemorySender, MigrationConnection, OverlayPass, OverlaySender, ZeroPages};
use crate::{MachineEvent, MigrationTarget};

/// The interval of the messages to the destination during a sync. The destination gives up after
/// 10 s without a message.
const MESSAGE_INTERVAL: Duration = Duration::from_secs(1);

/// A pass over the memory, for a snapshot in files or a migration.
#[derive(Debug)]
pub(crate) struct MemoryPass {
    /// The ID of the future snapshot.
    pub(crate) id: SnapshotId,
    /// The destination of the snapshot.
    pub(crate) target: Arc<SnapshotTarget>,
    /// The guest memory.
    pub(crate) memory: GuestMemory,
    /// The pages to copy.
    pub(crate) pages: PassPages,
    /// The sectors of the overlays to copy, in the order of the outline. Only a migration has them.
    pub(crate) overlays: Vec<OverlayPass>,
    /// The disks to make durable after the copy. Only a migration has them.
    pub(crate) other_disks: Vec<OtherDisk>,
    /// Cleared when the snapshot is cancelled.
    pub(crate) is_wanted: Arc<AtomicBool>,
}

/// The pages of a pass.
#[derive(Debug)]
pub(crate) enum PassPages {
    /// All pages with content. The file is empty.
    All,
    /// All changes since the parent of the snapshot. The file is empty.
    Changed(PageSet),
    /// The pages that were written after the start of the last pass. The target has their old
    /// contents.
    Again(PageSet),
}

/// The duration of the transfer of the overlays in a pass.
#[derive(Clone, Copy, Debug)]
struct OverlayTimes {
    /// The size of the sectors in bytes.
    size: u64,
    /// The duration including the sync.
    total: Duration,
    /// The duration of the sync.
    sync: Duration,
}

impl MemoryPass {
    /// Copies the pages and the sectors. Returns their size in bytes. An error ends the snapshot.
    pub(crate) fn write(
        &self,
        events: &EventSender,
        joint_sync: &mut JointSync,
    ) -> Result<u64, SnapshotError> {
        let written = self.write_to_target(events, joint_sync);
        written.inspect_err(|_| self.target.clear_after_error())
    }

    /// Copies the pages. After an error, the target can have a part of them.
    fn write_to_target(
        &self,
        events: &EventSender,
        joint_sync: &mut JointSync,
    ) -> Result<u64, SnapshotError> {
        let parts: Vec<Range<u64>> = match &self.pages {
            PassPages::All => self.memory.parts_with_content(),
            PassPages::Changed(pages) | PassPages::Again(pages) => {
                pages.ranges().map(positions_of).collect()
            }
        };
        let overlays = self.overlays.iter().map(OverlayPass::size);
        let size = overlays.fold(size_of(&parts), u64::saturating_add);
        let written = match (&*self.target, self.target.memory_file()) {
            (_, Some(place)) => self.write_to_file(place, parts, size, events)?,
            (SnapshotTarget::Migration(target), None) => {
                self.send(target, parts, size, events, joint_sync)?
            }
            // Streams have no passes, because the order of their parts is fixed.
            (_, None) => ControlFlow::Break(()),
        };
        // A cancellation also causes an error of a connection, which is not the actual reason.
        if written.is_break() || !self.is_wanted() {
            return Err(SnapshotError::Interrupted);
        }
        Ok(size)
    }

    /// Copies the pages to a file with random access.
    fn write_to_file(
        &self,
        place: FilePlace<'_>,
        parts: Vec<Range<u64>>,
        size: u64,
        events: &EventSender,
    ) -> Result<ControlFlow<()>, SnapshotError> {
        Ok(if let PassPages::Again(_) = self.pages {
            let is_wanted = |_| self.is_wanted();
            self.memory
                .overwrite_parts_of_file(place, parts, is_wanted)?
        } else {
            if let PassPages::Changed(_) = self.pages {
                fill_small_gaps(place.file, &parts).map_err(not_written(SnapshotFile::Memory))?;
            }
            let may_continue = self.progress(size, events);
            self.memory
                .write_parts_to_file(place, parts, may_continue)?
        })
    }

    /// Sends the sectors and the pages to the destination of a migration. The first pass waits
    /// until the destination has accepted the VM.
    fn send(
        &self,
        target: &MigrationTarget,
        parts: Vec<Range<u64>>,
        size: u64,
        events: &EventSender,
        joint_sync: &mut JointSync,
    ) -> Result<ControlFlow<()>, SnapshotError> {
        let mut transfer = target.transfer()?;
        let Some(vm) = &mut transfer.vm else {
            return Ok(ControlFlow::Break(()));
        };
        let zeros = match self.pages {
            PassPages::Again(_) => ZeroPages::Named,
            PassPages::All | PassPages::Changed(_) => ZeroPages::Omitted,
        };
        let mut may_continue = self.progress(size, events);
        let overlays = self.send_overlays(vm, &mut may_continue)?;
        let ControlFlow::Continue(overlays) = overlays else {
            return Ok(ControlFlow::Break(()));
        };
        let (memory_size, started) = (size_of(&parts), Instant::now());
        let sent = MemorySender::send(vm, &self.memory, parts, zeros, may_continue)?;
        let memory_time = started.elapsed();
        let started = Instant::now();
        if sent.is_continue() {
            self.write_other_disks(vm, joint_sync)?;
        }
        transfer.note_disk_time(started.elapsed());
        transfer.note_speed(memory_size, memory_time);
        if let Some(OverlayTimes { size, total, sync }) = overlays {
            transfer.note_overlay_speed(size, total, sync);
        }
        Ok(sent)
    }

    /// Sends the sectors of the overlays, and waits until they are durable. The pause then needs to
    /// wait only for the last ones.
    fn send_overlays(
        &self,
        vm: &mut DepartingVm<MigrationConnection, MigrationConnection>,
        mut goes_on: impl FnMut(u64) -> bool,
    ) -> Result<ControlFlow<(), Option<OverlayTimes>>, SnapshotError> {
        if self.overlays.is_empty() {
            return Ok(ControlFlow::Continue(None));
        }
        let started = Instant::now();
        for (number, pass) in (0..).zip(&self.overlays) {
            if OverlaySender::send(vm, number, pass, &mut goes_on)?.is_break() {
                return Ok(ControlFlow::Break(()));
            }
        }
        let sync_started = Instant::now();
        vm.sync_sectors()?;
        let sizes = self.overlays.iter().map(OverlayPass::size);
        Ok(ControlFlow::Continue(Some(OverlayTimes {
            size: sizes.fold(0, u64::saturating_add),
            total: started.elapsed(),
            sync: sync_started.elapsed(),
        })))
    }

    /// Makes the other disks durable while the guest is running.
    fn write_other_disks(
        &self,
        vm: &mut DepartingVm<MigrationConnection, MigrationConnection>,
        joint_sync: &mut JointSync,
    ) -> Result<(), SnapshotError> {
        let mut last_message = Instant::now();
        let mut sent = Ok(());
        for disk in &self.other_disks {
            let written = disk.writer.write_ahead(joint_sync, || {
                if sent.is_ok() && last_message.elapsed() >= MESSAGE_INTERVAL {
                    sent = self.repeat_first_page(vm);
                    last_message = Instant::now();
                }
                sent.is_ok() && self.is_wanted()
            });
            written.map_err(|source| disk.not_written(source))?;
            if sent.is_err() || !self.is_wanted() {
                break;
            }
        }
        sent
    }

    /// Sends the first page again, only to show the destination that this host still exists.
    fn repeat_first_page(
        &self,
        vm: &mut DepartingVm<MigrationConnection, MigrationConnection>,
    ) -> Result<(), SnapshotError> {
        let first = iter::once(0..PAGE_SIZE).collect();
        MemorySender::send(vm, &self.memory, first, ZeroPages::Named, |_| true).map(drop)
    }

    /// Returns a function to call before each piece of a pass, with the size of the piece. The
    /// function reports the progress of the first pass, and returns whether to continue.
    fn progress<'pass>(
        &'pass self,
        size: u64,
        events: &'pass EventSender,
    ) -> impl FnMut(u64) -> bool + use<'pass> {
        let is_first = !matches!(self.pages, PassPages::Again(_));
        let mut count = is_first.then(|| ProgressCount::new(self.id, 0, size, Instant::now()));
        move |next| {
            let count = count.as_mut();
            if let Some(progress) = count.and_then(|count| count.begin_piece(next, Instant::now()))
            {
                events.send(MachineEvent::SnapshotProgress(progress));
            }
            self.is_wanted()
        }
    }

    /// Returns whether the snapshot is neither cancelled nor invalid.
    fn is_wanted(&self) -> bool {
        self.is_wanted.load(Ordering::Acquire) && self.memory.check_content().is_ok()
    }
}
