//! A machine that is paused for a snapshot.
//!
//! Most of the memory has already been copied, see [`LiveCopy`]. The machine is paused until the
//! snapshot contains the state and the rest of the memory. The guest then resumes, while the disks
//! are copied and the files are made durable. Changes of the guest from then on are tracked for the
//! next incremental snapshot. If this snapshot fails, they are added to the changes since the
//! previous snapshot.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use kiln_block::{ChangesSince, CopyGuard, DiskWriter, SnapshotBasis};
use kiln_memory::GuestMemory;
use kiln_memory_hotplug::HeldBlocks;
use kiln_snapshot::{PageSet, SnapshotId};

use super::memory_changes::MemoryChanges;
use super::overlay_copies::OverlayCopies;
use super::virtio_devices::error_of_overlay;
use super::{LiveCopy, MachineError, Parts, PausedMachine, RestingMachine};
use crate::VcpuActivity;
use crate::console::{AttachError, ConsoleClient};
use crate::events::MachineEvents;
use crate::snapshot::{
    CopiedDisk, FinishedLiveCopy, MemoryView, OtherDisk, SavedContents, SnapshotError, SnapshotJob,
    SnapshotTarget, random_snapshot_id,
};

/// A machine that is paused until its snapshot contains the memory, or until the snapshot is
/// cancelled. The event [`MachineEvent::SnapshotCaptured`](crate::MachineEvent::SnapshotCaptured)
/// reports the former.
#[derive(Debug)]
#[must_use = "the guest does not run"]
pub(crate) struct SavingMachine {
    /// The machine.
    machine: RestingMachine,
    /// The ID of the snapshot.
    snapshot: SnapshotId,
    /// For each disk in the snapshot, the state for the resumption of the guest.
    disks: Vec<Option<DiskInSnapshot>>,
    /// Whether the snapshot is still wanted. A cancellation clears this flag.
    is_wanted: Arc<AtomicBool>,
    /// Whether an incremental snapshot can have this one as its parent. A crash dump cannot be a
    /// parent, and changes are still tracked since the last snapshot.
    can_be_parent: bool,
    /// The plugged memory of a VM that migrates, which the destination already knows.
    _held_memory: Option<HeldBlocks>,
}

/// The state that a disk needs when the guest resumes during the copy of the disk.
#[derive(Debug)]
struct DiskInSnapshot {
    /// The set for changes from then on.
    changes: ChangesSince,
    /// The guard that delays writes to sectors that have not been copied yet.
    guard: CopyGuard,
}

/// A snapshot in progress after the resumption of the machine.
#[derive(Debug)]
pub(crate) struct BackgroundSnapshot {
    /// The ID of the snapshot.
    id: SnapshotId,
    /// Whether the snapshot is still wanted. A cancellation clears this flag.
    is_wanted: Arc<AtomicBool>,
    /// The changes before this snapshot, if they are tracked.
    earlier: Option<EarlierChanges>,
}

/// The changes between the previous snapshot and this one.
#[derive(Debug)]
struct EarlierChanges {
    /// The changes of the memory, if they are known.
    memory: Option<MemoryChanges>,
    /// The changes of each disk, if they are known.
    disks: Vec<Option<ChangesSince>>,
}

impl RestingMachine {
    /// Starts to write a snapshot. `time_to_deadline` is the remaining time of a VM that migrates.
    ///
    /// # Errors
    ///
    /// Fails if the state cannot be read, if memory was lost, or if the changes for an incremental
    /// snapshot are unknown. The machine is unchanged in these cases.
    pub(crate) fn save(
        mut self,
        target: Arc<SnapshotTarget>,
        live_copy: Option<LiveCopy>,
        time_to_deadline: Option<Duration>,
    ) -> Result<SavingMachine, (Box<PausedMachine>, SnapshotError)> {
        let is_wanted = match &live_copy {
            Some(live_copy) => Arc::clone(live_copy.is_wanted()),
            None => target.new_flag(),
        };
        let can_be_parent = !target.is_dump();
        let is_migration = matches!(*target, SnapshotTarget::Migration(_));
        let held_memory = is_migration.then(|| self.parts.memory_devices.hold());
        let held_memory = held_memory.flatten();
        if let Some(held) = &held_memory {
            // The guest repeats a refused change as soon as it runs again, also on the destination.
            held.announce_end();
        }
        let job = self.snapshot_job(target, live_copy, Arc::clone(&is_wanted), time_to_deadline);
        match job {
            Ok((job, disks)) => {
                let snapshot = job.id();
                self.parts.loader.save(job);
                Ok(SavingMachine {
                    machine: self,
                    snapshot,
                    disks,
                    is_wanted,
                    can_be_parent,
                    _held_memory: held_memory,
                })
            }
            Err(error) => Err((Box::new(self.wake()), error)),
        }
    }

    /// Returns the job for the loader thread, and the state of each disk for the resumption of the
    /// guest.
    fn snapshot_job(
        &mut self,
        target: Arc<SnapshotTarget>,
        mut live_copy: Option<LiveCopy>,
        is_wanted: Arc<AtomicBool>,
        time_to_deadline: Option<Duration>,
    ) -> Result<(SnapshotJob, Vec<Option<DiskInSnapshot>>), SnapshotError> {
        self.memory().check_content().map_err(MachineError::from)?;
        if let Some(parent) = target.parent() {
            self.parts.check_parent(parent)?;
        }
        let id = match &live_copy {
            Some(live_copy) => live_copy.id(),
            None => random_snapshot_id()?,
        };
        // KVM may write to the guest memory while it saves the state, so the state is read before
        // the changes.
        let mut state = self.state()?;
        state.time_to_deadline_ms = time_to_deadline
            .map(|time_left| u64::try_from(time_left.as_millis()).unwrap_or(u64::MAX));
        if self.parts.is_panic_target(&target) {
            // The directory may not exist where the snapshot is restored.
            state.spec.lifecycle.panic_snapshot = None;
        }
        if !target.is_dump() {
            let devices = &self.parts.io_devices;
            state.vhost_user = devices.save_back_ends(&self.parts.spec)?;
        }
        let overlays = match &mut live_copy {
            Some(live_copy) => live_copy.last_overlay_passes(),
            None => OverlayCopies::begin(&self.parts, &target)?.begin_pass(),
        };
        let (changes, live_copy) = self.collect_changes(live_copy)?;
        let (memory, view) = self.memory_for(&target)?;
        let mut contents = SavedContents {
            state,
            memory,
            view,
            changes,
            live_copy,
            overlays,
            disks: Vec::new(),
            other_disks: Vec::new(),
        };
        let disks = if target.is_dump() {
            Vec::new()
        } else {
            contents.other_disks = self.parts.other_disks(&target);
            self.add_disks(&target, &mut contents)?
        };
        let job = SnapshotJob::new(id, target, contents, is_wanted);
        Ok((job, disks))
    }

    /// Returns the memory to write. Without a log of the writes of the guest, no live copy is
    /// possible, and a frozen copy reduces the pause instead. The guest is paused during a stream
    /// anyway, because of its disks.
    fn memory_for(
        &self,
        target: &SnapshotTarget,
    ) -> Result<(GuestMemory, MemoryView), MachineError> {
        let memory = self.memory();
        if target.memory_file().is_some() {
            self.parts.board.vm.prepare_memory_copy()?;
            if let Some(frozen) = memory.frozen_copy()? {
                return Ok((frozen, MemoryView::Frozen));
            }
        }
        Ok((memory.clone(), MemoryView::Shared))
    }

    /// Adds the disks of the target to the contents.
    fn add_disks(
        &self,
        target: &SnapshotTarget,
        contents: &mut SavedContents,
    ) -> Result<Vec<Option<DiskInSnapshot>>, MachineError> {
        let basis = match target.parent() {
            Some(_) => SnapshotBasis::LastSnapshot,
            None => SnapshotBasis::ListedLayers,
        };
        let disks = self
            .parts
            .io_devices
            .disks
            .iter()
            .zip(&self.parts.spec.disks);
        let disks = disks.map(|(disk, spec)| {
            let id = spec.id.clone().unwrap_or_default();
            if target.copies_overlay_of(spec) {
                // After a failed sync, the files can lack data that the guest has written.
                let checked = disk.check_syncs();
                checked.map_err(|source| error_of_overlay(spec, source))?;
                return Ok(None);
            }
            if !target.has_disk(spec) {
                return Ok(None);
            }
            let copy = disk.disk_copy(basis);
            let copy = copy.map_err(|source| error_of_overlay(spec, source))?;
            let disk = DiskInSnapshot {
                changes: copy.changes_afterwards(),
                guard: copy.guard(),
            };
            contents.disks.push(CopiedDisk { id, copy });
            Ok(Some(disk))
        });
        disks.collect()
    }

    /// Returns the known changes since the last snapshot, and the remaining pages of a live copy.
    fn collect_changes(
        &mut self,
        live_copy: Option<LiveCopy>,
    ) -> Result<(PageSet, Option<FinishedLiveCopy>), MachineError> {
        let parts = &mut self.parts;
        if parts.changes.is_none() && live_copy.is_none() {
            return Ok((PageSet::new(0), None));
        }
        let last = parts.take_logged_pages()?;
        let live_copy = live_copy.map(|live_copy| FinishedLiveCopy {
            copied: live_copy.copied(),
            remaining: live_copy.into_remaining_pages(&last),
        });
        let changes = parts.changes.as_ref();
        let changes = changes.map_or_else(|| PageSet::new(0), |changes| changes.pages().clone());
        Ok((changes, live_copy))
    }
}

impl SavingMachine {
    /// Returns the ID of the snapshot.
    pub(crate) fn snapshot(&self) -> SnapshotId {
        self.snapshot
    }

    /// Returns the guest memory.
    pub(crate) fn memory(&self) -> &GuestMemory {
        self.machine.memory()
    }

    /// Returns the machine without its vCPUs.
    pub(crate) fn parts(&self) -> &Parts {
        &self.machine.parts
    }

    /// Returns the machine without its vCPUs, for changes.
    pub(crate) fn parts_mut(&mut self) -> &mut Parts {
        &mut self.machine.parts
    }

    /// Returns the activity of each vCPU.
    pub(crate) fn vcpu_activity(&self) -> Vec<VcpuActivity> {
        self.machine.vcpu_activity()
    }

    /// Resumes the devices during the rest of the snapshot. The snapshot must already contain the
    /// memory. The caller ends the write log after the resumption of the guest, because this takes
    /// several milliseconds.
    pub(crate) fn wake_during_copy(mut self) -> (PausedMachine, BackgroundSnapshot) {
        let snapshot = BackgroundSnapshot {
            id: self.snapshot,
            is_wanted: Arc::clone(&self.is_wanted),
            earlier: self.begin_new_changes(),
        };
        let disks = self.machine.parts.io_devices.disks.iter();
        for (disk, copied) in disks.zip(self.disks) {
            if let Some(copied) = copied {
                disk.guard_copy(copied.guard);
            }
        }
        (self.machine.wake(), snapshot)
    }

    /// Tracks changes from this snapshot on, if this is enabled. Returns the previous changes.
    fn begin_new_changes(&mut self) -> Option<EarlierChanges> {
        let parts = &mut self.machine.parts;
        if !self.can_be_parent || !parts.spec.memory.track_changes {
            return None;
        }
        let memory = parts.changes.take();
        let disks = parts.io_devices.disks.iter().zip(&self.disks);
        // For a disk that is not in this snapshot, all data counts as changed in the next one.
        let disks = disks.map(|(disk, copied)| {
            let changes = copied.as_ref().map(|copied| copied.changes.clone());
            disk.replace_changes(changes)
        });
        let disks = disks.collect();
        if let Err(error) = self.machine.count_changes_since(self.snapshot) {
            log::warn!(
                "cannot track changes since the snapshot {}: {error}",
                self.snapshot
            );
        }
        Some(EarlierChanges { memory, disks })
    }

    /// Resumes the devices, and cancels the snapshot without waiting.
    pub(crate) fn wake(self) -> PausedMachine {
        // The flag must be cleared before the memory changes, so that a snapshot with a set flag is
        // consistent.
        self.is_wanted.store(false, Ordering::Release);
        self.machine.parts.end_write_log();
        self.machine.wake()
    }

    /// Returns whether the guest kernel has panicked since the boot.
    pub(crate) fn has_panicked(&self) -> bool {
        self.machine.parts.board.has_panicked()
    }

    /// Returns the receiver of machine events.
    pub(crate) fn events(&self) -> &MachineEvents {
        &self.machine.parts.events
    }

    /// Attaches a client to the console.
    pub(crate) fn attach_console(&self, client: ConsoleClient) -> Result<(), AttachError> {
        self.machine.parts.attach_console(client)
    }
}

impl BackgroundSnapshot {
    /// Returns the ID of the snapshot.
    pub(crate) fn id(&self) -> SnapshotId {
        self.id
    }

    /// Cancels the snapshot without waiting.
    pub(crate) fn cancel(&self) {
        self.is_wanted.store(false, Ordering::Release);
    }
}

impl Parts {
    /// Returns the disks whose content the target does not contain, and the pmem devices, whose
    /// content is never in a snapshot.
    pub(super) fn other_disks(&self, target: &SnapshotTarget) -> Vec<OtherDisk> {
        let pmem = self.io_devices.pmem.iter().zip(&self.spec.pmem);
        let pmem = pmem.map(|(device, spec)| OtherDisk {
            name: format!("pmem device `{}`", spec.id.as_deref().unwrap_or_default()),
            writer: DiskWriter::of_image(device.image()),
        });
        let disks = self.io_devices.disks.iter().zip(&self.spec.disks);
        let disks =
            disks.filter(|(_, spec)| !target.copies_overlay_of(spec) && !target.has_disk(spec));
        let disks = disks.map(|(disk, spec)| OtherDisk {
            name: format!("disk `{}`", spec.id.as_deref().unwrap_or_default()),
            writer: disk.disk_writer(),
        });
        pmem.chain(disks).collect()
    }

    /// Checks that the changes since a snapshot are known.
    pub(super) fn check_parent(&self, parent: SnapshotId) -> Result<(), SnapshotError> {
        if !self.spec.memory.track_changes {
            return Err(SnapshotError::NotTracked);
        }
        let last = self.changes.as_ref().map(MemoryChanges::snapshot);
        if last != Some(parent) {
            return Err(SnapshotError::ChangesUnknown { parent, last });
        }
        Ok(())
    }

    /// Restores the previous parent for the next incremental snapshot, after a failed or cancelled
    /// snapshot.
    pub(crate) fn forget_snapshot(&mut self, snapshot: BackgroundSnapshot) {
        let Some(earlier) = snapshot.earlier else {
            return;
        };
        self.changes = match (earlier.memory, self.changes.take()) {
            (Some(mut earlier), Some(later)) => {
                earlier.add_later(&later);
                Some(earlier)
            }
            // One of the two sets of changes is unknown.
            _ => None,
        };
        // The devices may be running, so the changes of the disks are restored later.
        self.earlier_disk_changes = earlier.disks;
        // Without known changes, no snapshot needs the log.
        self.end_write_log();
    }

    /// Completes [`Self::forget_snapshot`] for the disks. The devices must be at rest.
    pub(super) fn restore_disk_changes(&mut self) {
        let earlier = std::mem::take(&mut self.earlier_disk_changes);
        for (disk, earlier) in self.io_devices.disks.iter().zip(earlier) {
            disk.restore_changes(earlier);
        }
    }
}
