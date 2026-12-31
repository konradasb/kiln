//! The part of a snapshot during which the VM is running: the copy of its memory in passes.

use std::sync::Arc;

use kiln_snapshot::SnapshotId;

use super::UnfinishedSnapshot;
use crate::lifecycle::{Phase, Vm};
use crate::machine::{LiveCopy, LiveCopyStep};
use crate::snapshot::{SnapshotError, SnapshotTarget};

impl Vm {
    /// Starts to copy the memory if the VM is running and has no snapshot in progress. Returns
    /// `None` if the VM must be paused for the whole snapshot.
    pub(super) fn begin_live_copy(
        &mut self,
        target: &Arc<SnapshotTarget>,
    ) -> Result<Option<LiveCopy>, SnapshotError> {
        if self.unfinished_snapshot.is_some() || !matches!(self.phase, Phase::Running(_)) {
            return Ok(None);
        }
        let begun = self.change_memory(|parts| parts.begin_live_copy(target));
        let live_copy = begun.transpose()?.flatten();
        if let Some(live_copy) = live_copy {
            if matches!(self.phase, Phase::Running(_)) {
                return Ok(Some(live_copy));
            }
            live_copy.cancel(self.parts());
        }
        Ok(None)
    }

    /// Continues a snapshot after a copy pass over the memory.
    pub(in crate::lifecycle) fn go_on_with_live_copy(
        &mut self,
        id: SnapshotId,
        result: Result<u64, SnapshotError>,
    ) {
        let live_copy = match self.unfinished_snapshot.take() {
            Some(UnfinishedSnapshot::Memory(live_copy)) if live_copy.id() == id => live_copy,
            // The snapshot was cancelled.
            unfinished => {
                self.unfinished_snapshot = unfinished;
                return;
            }
        };
        let target = Arc::clone(live_copy.target());
        if let Err(error) = self.try_live_copy(live_copy, result) {
            // The loader thread no longer writes to this target, and has cleared the files only
            // after its own errors.
            target.clear_after_error();
            self.snapshot_outcome = Some(Err(error));
        }
    }

    /// Starts another copy pass, or pauses the VM for the rest of the memory.
    fn try_live_copy(
        &mut self,
        mut live_copy: LiveCopy,
        result: Result<u64, SnapshotError>,
    ) -> Result<(), SnapshotError> {
        let Some(parts) = self.parts_mut() else {
            return Err(SnapshotError::Interrupted);
        };
        let step = result.and_then(|copied| live_copy.go_on(parts, copied));
        match step {
            Ok(LiveCopyStep::Pass) => {
                self.unfinished_snapshot = Some(UnfinishedSnapshot::Memory(live_copy));
                Ok(())
            }
            Ok(LiveCopyStep::Rest) => {
                let target = Arc::clone(live_copy.target());
                let saved = self.halt_and_save(target, Some(live_copy));
                if saved.is_err()
                    && let Some(parts) = self.parts()
                {
                    parts.end_write_log();
                }
                saved
            }
            Err(error) => {
                live_copy.cancel(Some(parts));
                Err(error)
            }
        }
    }
}
