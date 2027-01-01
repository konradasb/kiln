//! The completion of a merge whose command was killed before it had recorded the result.

use crate::background::{BackgroundVm, PATIENCE};
use crate::failure::Failure;

use super::{replace_layers, uses};

impl BackgroundVm {
    /// Records the result of a merge whose command was killed, if there is one. The caller holds
    /// the lock for changes.
    ///
    /// The guest may have compromised the process. Its answer therefore only decides between the
    /// original layers and the file that the command has named. Without an answer, the result stays
    /// unknown.
    pub(in crate::background) fn complete_interrupted_merge(&self) -> Result<(), Failure> {
        let Some(merge) = self.directory.unfinished_merge()? else {
            return Ok(());
        };
        let Ok(answer) = self.reported_within(PATIENCE) else {
            return Ok(());
        };
        let is_used = match &answer {
            Some(vm) => uses(&vm.spec, &merge),
            // Both have the same content. The user can have removed the original layers.
            None => merge.merged.exists() && !merge.layers.iter().all(|layer| layer.exists()),
        };
        if is_used {
            let mut recorded = self.directory.read_vm()?;
            if replace_layers(&mut recorded.spec, &merge) {
                self.directory.write_vm(&recorded)?;
            }
        }
        // A process that runs can still have the request of the killed command.
        if is_used || answer.is_none() {
            self.directory.remove_unfinished_merge()?;
        }
        Ok(())
    }
}
