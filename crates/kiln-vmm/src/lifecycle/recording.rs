//! Recording of the working set of a restored VM.

use std::fs::File;

use kiln_snapshot::{SnapshotId, WorkingSet};

use super::{Phase, Vm};
use crate::machine::NOT_RESTORED;
use crate::snapshot::{RecordError, check_file};

impl Vm {
    /// Writes the working set of the guest since its restore from this snapshot to an empty file.
    /// Later restores are faster if this file is stored as `working-set` in the snapshot directory.
    /// The VM continues in the meantime.
    ///
    /// # Errors
    ///
    /// Fails if the VM was not restored from this snapshot, if the snapshot already had a working
    /// set, or if the guest has rebooted since the restore. Also fails if the host cannot track
    /// page accesses, or if the file is not empty.
    pub fn record_working_set(
        &self,
        snapshot: SnapshotId,
        mut file: File,
    ) -> Result<WorkingSet, RecordError> {
        check_file(&file)?;
        if matches!(self.phase, Phase::Saving(_)) {
            return Err(RecordError::SnapshotInProgress);
        }
        let is_over = matches!(self.phase, Phase::Stopped(..));
        let Some(parts) = self.parts().filter(|_| !is_over) else {
            let reason = if is_over {
                "the VM has stopped"
            } else {
                NOT_RESTORED
            };
            return Err(RecordError::NotKnown { reason });
        };
        let working_set = parts.early_use().record(snapshot)?;
        working_set.write(&mut file)?;
        Ok(working_set)
    }
}
