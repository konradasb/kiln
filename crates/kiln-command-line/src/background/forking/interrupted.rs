//! The completion of a fork whose command was killed before it had recorded the result.

use std::mem;

use kiln_api::Vm;
use kiln_error_codes::ErrorCode;

use super::settling::{Candidates, VmNow, remove_overlays, take_blank};
use crate::background::{BackgroundVm, PATIENCE};
use crate::failure::Failure;
use crate::runtime_directory::{Overlays, UnfinishedFork};
use crate::vm_client::is_gone;

impl BackgroundVm {
    /// Records the result of a fork whose command was killed, if there is one. Each change of a VM
    /// begins with this step, because it uses the record. The caller holds the lock for changes.
    ///
    /// A process that does not respond makes the result unknown, and this method fails.
    pub(in crate::background) fn complete_interrupted_fork(&self) -> Result<(), Failure> {
        let Some(fork) = self.directory.unfinished_fork()? else {
            return Ok(());
        };
        let answer = match self.client.vm(PATIENCE) {
            Ok(vm) => Some(vm),
            Err(error) if is_gone(&error) || error.code() == Some(ErrorCode::VmNotFound) => None,
            Err(error) => return Err(self.client.failure(error)),
        };
        let mut recorded = self.directory.read_vm()?;
        match fork {
            UnfinishedFork::Parent { new_overlays } => {
                let now = state_of(answer.as_ref());
                self.settle_overlays(&mut recorded, &new_overlays, &now, None)
            }
            UnfinishedFork::Child {
                parent_overlays, ..
            } => {
                let now = state_of(answer.as_ref());
                Candidates::Below(&parent_overlays).settle(&mut recorded.spec, &now)?;
                if let Some(answer) = answer {
                    // As after a complete fork, these values cause no action on the host.
                    if let (Some(vsock), Some(now)) = (&mut recorded.spec.vsock, &answer.spec.vsock)
                    {
                        vsock.cid = now.cid;
                    }
                    recorded.process = answer.process;
                    recorded.state = answer.state;
                }
                self.directory.write_vm(&recorded)?;
                self.directory.remove_unfinished_fork()
            }
        }
    }

    /// Records which of the new overlays the VM uses, and removes the others once its process has
    /// ended. A process that runs can still have the request of a killed command, and use them
    /// later. `of_answered` are the new overlays of a request that it has answered.
    pub(super) fn settle_overlays(
        &self,
        recorded: &mut Vm,
        new_overlays: &Overlays,
        now: &VmNow,
        of_answered: Option<&Overlays>,
    ) -> Result<(), Failure> {
        let before = recorded.spec.clone();
        let mut left = Candidates::Above(new_overlays).settle(&mut recorded.spec, now)?;
        if recorded.spec != before {
            self.directory.write_vm(recorded)?;
        }
        let unused = match (now, of_answered) {
            (VmNow::Ended, _) => mem::take(&mut left),
            (VmNow::Uses(_), Some(answered)) => take_blank(&mut left, answered),
            (VmNow::Uses(_), None) => Overlays::new(),
        };
        // A later fork can use the path of a removed file for a child, so this VM forgets the path
        // first.
        self.replace_new_overlays(new_overlays, left)?;
        remove_overlays(&unused);
        Ok(())
    }

    /// Records the new overlays that the VM may still use. `before` are those in the current file.
    pub(super) fn replace_new_overlays(
        &self,
        before: &Overlays,
        new_overlays: Overlays,
    ) -> Result<(), Failure> {
        if new_overlays.is_empty() {
            self.directory.remove_unfinished_fork()
        } else if new_overlays == *before {
            Ok(())
        } else {
            let fork = UnfinishedFork::Parent { new_overlays };
            self.directory.write_unfinished_fork(&fork)
        }
    }

    /// Returns the new overlays of earlier forks that the VM may still use.
    pub(super) fn earlier_overlays(&self) -> Result<Overlays, Failure> {
        Ok(match self.directory.unfinished_fork()? {
            Some(UnfinishedFork::Parent { new_overlays }) => new_overlays,
            Some(UnfinishedFork::Child { .. }) | None => Overlays::new(),
        })
    }
}

/// Returns what the response of a process says about the disks. Without a response, the process has
/// ended.
fn state_of(answer: Option<&Vm>) -> VmNow {
    answer.map_or(VmNow::Ended, |vm| VmNow::Uses(Box::new(vm.spec.clone())))
}
