//! The part of a snapshot that remains after the machine is at rest: the write.

mod to_destination;
mod to_dump;
mod to_files;
mod to_stream;

use std::env::consts::ARCH;
use std::io;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use kiln_block::{DiskCopy, DiskWriter, SavedPart};
use kiln_memory::{GuestMemory, JointSync};
use kiln_random::random_bytes;
use kiln_snapshot::{
    Checksum, Description, DiskContents, PAGE_SIZE, PageSet, SavedDisk, SnapshotId, write_state,
};
use kiln_units::rfc3339;

use super::progress::ProgressCount;
use super::{SnapshotError, SnapshotFile, SnapshotTarget};
use crate::events::EventSender;
use crate::machine::DiskIdentity;
use crate::migration::{OverlayPass, SentVm};
use crate::{MachineError, MachineEvent, MachineState};

/// A snapshot to write.
///
/// Unless it is frozen, the memory must not change before the event
/// [`MachineEvent::SnapshotCaptured`] or a cancellation. The guest can resume after that event. The
/// guards of the disks delay writes of the guest to sectors that have not been copied yet.
#[derive(Debug)]
pub(crate) struct SnapshotJob {
    /// The destination.
    target: Arc<SnapshotTarget>,
    /// The description of the snapshot.
    description: Description,
    /// The contents.
    contents: SavedContents,
    /// Cleared when the snapshot is cancelled.
    is_wanted: Arc<AtomicBool>,
}

/// The contents of the small files of a snapshot.
#[derive(Debug)]
struct SerializedState {
    /// The state of the devices and the vCPUs, with the description of the snapshot.
    device_state: Vec<u8>,
    /// The set of changed pages, for an incremental snapshot.
    changed_pages: Option<Vec<u8>>,
}

/// The result of a snapshot.
#[derive(Debug)]
pub(crate) enum Written {
    /// The snapshot is complete.
    Complete(Saved),
    /// The destination of a migration has all contents, and waits for the release of the VM.
    Sent(Description, Box<SentVm>),
}

/// A completed snapshot, crash dump or merge of disk layers.
#[derive(Clone, Debug, PartialEq)]
pub enum Saved {
    /// A snapshot, with its description.
    Snapshot(Description),
    /// A crash dump.
    Dump(SavedDump),
    /// A merge of the layers that the spec of a disk does not contain.
    Layers(LayerCounts),
}

/// The numbers of the layers of a disk at the start of a merge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayerCounts {
    /// The number of layers in the spec of the disk.
    pub listed: usize,
    /// The number of layers above them. The merged layer has their content.
    pub unlisted: usize,
}

/// The description of a crash dump.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SavedDump {
    /// The release of the guest's Linux kernel, or `None` if the memory does not contain the
    /// description that a debugger needs.
    pub kernel: Option<String>,
}

/// A disk or a pmem device whose content the snapshot does not contain, or contains only in part.
#[derive(Debug)]
pub(crate) struct OtherDisk {
    /// The kind and the ID of the device, for an error message.
    pub(crate) name: String,
    /// The writer of its files.
    pub(crate) writer: DiskWriter,
}

impl OtherDisk {
    /// Returns the error for a failed write.
    pub(super) fn not_written(&self, source: io::Error) -> SnapshotError {
        SnapshotError::DiskNotWritten {
            device: self.name.clone(),
            source,
        }
    }
}

/// The relation between the memory of a snapshot and that of the guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MemoryView {
    /// The guest has the same memory, so it must not run before the memory is written.
    Shared,
    /// The memory is a copy that does not change, so the guest can run while it is written.
    Frozen,
}

/// The contents of a machine for a snapshot.
#[derive(Debug)]
pub(crate) struct SavedContents {
    /// The machine state.
    pub(crate) state: MachineState,
    /// The guest memory.
    pub(crate) memory: GuestMemory,
    /// The relation of this memory to that of the guest.
    pub(crate) view: MemoryView,
    /// The changes of the memory since the parent, for an incremental snapshot.
    pub(crate) changes: PageSet,
    /// The live copy of the memory, if there is one.
    pub(crate) live_copy: Option<FinishedLiveCopy>,
    /// The remaining sectors of the overlays that a migration copies, in the order of the outline.
    pub(crate) overlays: Vec<OverlayPass>,
    /// The disks in the snapshot.
    pub(crate) disks: Vec<CopiedDisk>,
    /// The other disks. All completed writes of the guest are written to their files, so that a
    /// copy of these files matches the snapshot.
    pub(crate) other_disks: Vec<OtherDisk>,
    /// The persistent layers of the disks in the snapshot. The snapshot refers to them, so it is
    /// complete only when they are durable.
    pub(crate) layers: Vec<OtherDisk>,
}

/// A copy of the memory that was made while the guest was running.
#[derive(Debug)]
pub(crate) struct FinishedLiveCopy {
    /// The size of the first pass, in bytes.
    pub(crate) copied: u64,
    /// The pages that were written after their copy.
    pub(crate) remaining: PageSet,
}

/// A disk in a snapshot.
#[derive(Debug)]
pub(crate) struct CopiedDisk {
    /// The ID of the disk.
    pub(crate) id: String,
    /// The copy to make.
    pub(crate) copy: DiskCopy,
}

impl SnapshotJob {
    /// Creates the job for these contents. For an incremental snapshot, only the pages in `changes`
    /// are written.
    pub(crate) fn new(
        id: SnapshotId,
        target: Arc<SnapshotTarget>,
        mut contents: SavedContents,
        is_wanted: Arc<AtomicBool>,
    ) -> Self {
        let identities = contents.disks.iter();
        let identities = identities.map(|disk| DiskIdentity::new(&disk.id, disk.copy.content_id()));
        contents.state.disk_identities = identities.collect();
        let disks = contents.disks.iter().map(|disk| SavedDisk {
            id: disk.id.clone(),
            contents: match disk.copy.part() {
                SavedPart::Full => DiskContents::Full,
                SavedPart::Changes => DiskContents::Changes,
                SavedPart::Nothing => DiskContents::Unchanged,
            },
        });
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let description = Description {
            id,
            parent: target.parent(),
            kiln: env!("CARGO_PKG_VERSION").to_owned(),
            architecture: ARCH.to_owned(),
            created: rfc3339(now.unwrap_or_default()),
            memory_bytes: contents.memory.whole_file_size(),
            page_bytes: PAGE_SIZE,
            changed_pages_crc32: None,
            disks: disks.collect(),
        };
        Self {
            target,
            description,
            contents,
            is_wanted,
        }
    }

    /// Returns the ID of the snapshot.
    pub(crate) fn id(&self) -> SnapshotId {
        self.description.id
    }

    /// Returns the name of the span of the write.
    pub(crate) fn span_name(&self) -> &'static str {
        match &*self.target {
            SnapshotTarget::Files(_) | SnapshotTarget::Stream(_) => "snapshot.write",
            SnapshotTarget::Dump(_) => "dump.write",
            SnapshotTarget::Migration(_) => "migration.send",
        }
    }

    /// Writes the snapshot. On return, the files are durable, or the output of the stream has
    /// accepted all data. Events report the progress of a long snapshot. The caller drops
    /// `joint_sync` after it has reported the result, because the drop is slow.
    pub(crate) fn write(
        mut self,
        events: &EventSender,
        joint_sync: &mut JointSync,
    ) -> Result<Written, SnapshotError> {
        let target = Arc::clone(&self.target);
        let mut written = self.write_to(&target, events, joint_sync);
        if !self.is_wanted() {
            // A cancellation also causes errors of the output, which are not the actual reason.
            written = Err(SnapshotError::Interrupted);
        }
        written.inspect_err(|_| target.clear_after_error())
    }

    /// Writes the snapshot to its target. After an error, the target can have a part of it.
    fn write_to(
        &mut self,
        target: &SnapshotTarget,
        events: &EventSender,
        joint_sync: &mut JointSync,
    ) -> Result<Written, SnapshotError> {
        match target {
            SnapshotTarget::Files(files) => {
                self.write_other_disks(&self.contents.other_disks)?;
                let state = self.serialize_state()?;
                self.write_to_files(files, &state, events, joint_sync)?;
            }
            SnapshotTarget::Stream(stream) => {
                self.write_other_disks(&self.contents.other_disks)?;
                let state = self.serialize_state()?;
                self.write_to_stream(stream, &state, events)?;
            }
            SnapshotTarget::Migration(migration) => {
                let state = self.serialize_state()?;
                let vm =
                    self.send_to_destination(migration, &state.device_state, events, joint_sync)?;
                return Ok(Written::Sent(self.description.clone(), Box::new(vm)));
            }
            SnapshotTarget::Dump(dump) => {
                let saved = self.write_dump(dump, events)?;
                return Ok(Written::Complete(Saved::Dump(saved)));
            }
        }
        let description = self.description.clone();
        Ok(Written::Complete(Saved::Snapshot(description)))
    }

    /// Serializes the state, and completes the description that it contains.
    fn serialize_state(&mut self) -> Result<SerializedState, SnapshotError> {
        let changes = &self.contents.changes;
        let changed_pages = self.description.parent.map(|_| changes.to_bytes());
        self.description.changed_pages_crc32 = changed_pages.as_deref().map(Checksum::of);
        let mut device_state = Vec::new();
        write_state(&mut device_state, &self.description, &self.contents.state)?;
        Ok(SerializedState {
            device_state,
            changed_pages,
        })
    }

    /// Makes disks or layers durable whose content the snapshot does not contain. Returns early if
    /// the snapshot is cancelled.
    fn write_other_disks(&self, disks: &[OtherDisk]) -> Result<(), SnapshotError> {
        for disk in disks {
            let written = disk.writer.write(|| self.is_wanted());
            written.map_err(|source| disk.not_written(source))?;
        }
        Ok(())
    }

    /// Returns the ranges of the memory file that remain to be written. All other ranges are zero,
    /// unchanged, or already in the file.
    fn memory_parts(&self) -> Vec<Range<u64>> {
        if let Some(live_copy) = &self.contents.live_copy {
            return live_copy.remaining.ranges().map(positions_of).collect();
        }
        match self.description.parent {
            Some(_) => self.contents.changes.ranges().map(positions_of).collect(),
            None => self.contents.memory.parts_with_content(),
        }
    }

    /// Returns a function to call before the write of each piece of the memory and the disks, with
    /// the size of the piece. The function reports the progress, and returns whether the snapshot
    /// is still wanted.
    fn progress<'job>(
        &'job self,
        memory_parts: &[Range<u64>],
        events: &'job EventSender,
    ) -> impl FnMut(u64) -> bool + use<'job> {
        let live_copy = self.contents.live_copy.as_ref();
        let copied = live_copy.map_or(0, |live_copy| live_copy.copied);
        let overlays = self.contents.overlays.iter().map(OverlayPass::size);
        let disks = self.contents.disks.iter().map(|disk| disk.copy.size());
        let size = disks
            .chain(overlays)
            .fold(size_of(memory_parts), u64::saturating_add);
        let size = size.saturating_add(copied);
        let mut count = ProgressCount::new(self.id(), copied, size, Instant::now());
        move |next| {
            if let Some(progress) = count.begin_piece(next, Instant::now()) {
                events.send(MachineEvent::SnapshotProgress(progress));
            }
            self.is_wanted()
        }
    }

    /// Reports that the guest can resume if the memory does not depend on the guest.
    fn release_guest_of_frozen_memory(&self, events: &EventSender) -> Result<(), SnapshotError> {
        match self.contents.view {
            MemoryView::Shared => Ok(()),
            MemoryView::Frozen => self.release_guest(events),
        }
    }

    /// Reports that the guest can resume if the snapshot contains the memory of the guest itself,
    /// all of which must be written.
    fn release_guest_of_shared_memory(&self, events: &EventSender) -> Result<(), SnapshotError> {
        match self.contents.view {
            MemoryView::Shared => self.release_guest(events),
            MemoryView::Frozen => Ok(()),
        }
    }

    /// Reports that the guest can resume, unless the snapshot has been cancelled.
    fn release_guest(&self, events: &EventSender) -> Result<(), SnapshotError> {
        // The devices resume only after this event, or after the flag has been cleared. A loss of
        // memory is recorded before any thread can read zeros. If the snapshot is still wanted at
        // this point, the written memory is therefore correct.
        if !self.is_wanted() {
            return Err(SnapshotError::Interrupted);
        }
        events.send(MachineEvent::SnapshotCaptured { id: self.id() });
        Ok(())
    }

    /// Returns whether the snapshot is neither cancelled nor invalid.
    fn is_wanted(&self) -> bool {
        self.is_wanted.load(Ordering::Acquire) && self.contents.memory.check_content().is_ok()
    }
}

/// Returns a random ID, which is unique.
///
/// # Errors
///
/// Fails if the host cannot provide random numbers.
pub(crate) fn random_snapshot_id() -> Result<SnapshotId, MachineError> {
    let id = random_bytes().map_err(MachineError::exhausted("to provide random numbers"))?;
    Ok(SnapshotId::from_random(id))
}

/// Returns the total size of ranges of a file.
pub(super) fn size_of(parts: &[Range<u64>]) -> u64 {
    let sizes = parts.iter().map(|part| part.end.saturating_sub(part.start));
    sizes.fold(0, u64::saturating_add)
}

/// Returns the position of pages in the memory file.
pub(super) fn positions_of(pages: Range<u64>) -> Range<u64> {
    pages.start.saturating_mul(PAGE_SIZE)..pages.end.saturating_mul(PAGE_SIZE)
}

/// Returns a function that converts an I/O error to the error for this file.
pub(super) fn not_written(file: SnapshotFile) -> impl FnOnce(io::Error) -> SnapshotError {
    move |source| SnapshotError::NotWritten { file, source }
}

#[cfg(test)]
mod tests;
