//! The transfer of a machine to the destination of a migration.

use std::ops::ControlFlow;
use std::time::Instant;

use kiln_memory::JointSync;
use kiln_migration::{DepartingVm, MigrationError};

use super::{CopiedDisk, SavedContents, SnapshotJob, size_of};
use crate::events::EventSender;
use crate::migration::{
    MemorySender, MigrationConnection, MigrationTarget, OverlaySender, SentVm, ZeroPages,
};
use crate::snapshot::SnapshotError;
use crate::snapshot::disk_sync::sync_other_disks;

impl SnapshotJob {
    /// Sends the rest of the overlays and the memory, this state and the disks. On return, the
    /// destination has confirmed all contents. The guest stays paused.
    pub(super) fn send_to_destination(
        &self,
        target: &MigrationTarget,
        state: &[u8],
        events: &EventSender,
        joint_sync: &mut JointSync,
    ) -> Result<SentVm, SnapshotError> {
        let started = Instant::now();
        let SavedContents {
            memory,
            overlays,
            disks,
            other_disks,
            layers,
            ..
        } = &self.contents;
        let mut transfer = target.transfer()?;
        let mut vm = transfer.vm.take().ok_or(SnapshotError::Interrupted)?;
        let parts = self.memory_parts();
        let zeros = if self.contents.live_copy.is_some() {
            ZeroPages::Named
        } else {
            ZeroPages::Omitted
        };
        let size = size_of(&parts);
        let mut may_continue = self.progress(&parts, events);
        // The destination makes the overlays durable before it confirms the contents.
        for (number, pass) in (0..).zip(overlays) {
            if OverlaySender::send(&mut vm, number, pass, &mut may_continue)?.is_break() {
                return Err(SnapshotError::Interrupted);
            }
        }
        let sent = MemorySender::send(&mut vm, memory, parts, zeros, &mut may_continue)?;
        if sent.is_break() {
            return Err(SnapshotError::Interrupted);
        }
        if self.contents.live_copy.is_none() {
            let all = other_disks.iter().chain(layers);
            sync_other_disks(&mut vm, memory, all, joint_sync, || self.is_wanted())?;
        }
        // The rest is short, also after a live copy, whose passes have written most of the data.
        self.write_other_disks(other_disks)?;
        self.write_other_disks(layers)?;
        if !self.is_wanted() {
            return Err(SnapshotError::Interrupted);
        }
        vm.send_state(state)?;
        for disk in disks {
            if disk.send(&mut vm, &mut may_continue)?.is_break() {
                return Err(SnapshotError::Interrupted);
            }
        }
        if !may_continue(0) {
            return Err(SnapshotError::Interrupted);
        }
        let sent = vm.finish()?;
        log::debug!(
            "sent the last {size} bytes of the memory, the state and the disks in {:?}",
            started.elapsed()
        );
        Ok(sent)
    }
}

impl CopiedDisk {
    /// Sends the content of the disk. `may_continue` stops the operation by returning `false`.
    fn send(
        &self,
        vm: &mut DepartingVm<MigrationConnection, MigrationConnection>,
        may_continue: impl FnMut(u64) -> bool,
    ) -> Result<ControlFlow<()>, MigrationError> {
        vm.begin_disk(&self.id, self.copy.file_size())?;
        let mut failure = None;
        let sent = self.copy.read(may_continue, |position, data| {
            vm.send_disk_data(position, data).map_err(|error| {
                failure = Some(error);
                std::io::ErrorKind::Other.into()
            })
        });
        match failure {
            Some(error) => Err(error),
            None => Ok(sent?),
        }
    }
}

#[cfg(test)]
mod tests;
