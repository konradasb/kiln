//! The transition of a running or paused machine to rest, for operations that need exclusive use of
//! its state, such as a fork.

use super::saving::Afterwards;
use super::{Action, Phase, StopReason, Vm, VmState};
use crate::{MachineError, RestingMachine};

/// What happens to the devices that the guest has released before a pause.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Released {
    /// They are removed.
    Removed,
    /// They stay until the end of the snapshot.
    Kept,
}

/// The reason why a machine cannot be brought to rest.
pub(super) enum Restless {
    /// The VM is neither running nor paused.
    State(VmState),
    /// A snapshot of the VM is in progress.
    Saving,
    /// A debugger is attached to the VM.
    Debugged,
    /// The machine is unchanged, because a device has not come to rest, or because the VM may run
    /// on the destination of its migration.
    Unchanged(MachineError),
    /// The machine has failed, and the VM has stopped.
    Ended,
}

impl Vm {
    /// Brings the machine to rest, and returns it with the intended state of the VM afterwards. The
    /// VM has no machine until the caller returns it.
    ///
    /// The guest may have released devices or rebooted immediately before the pause. The caller
    /// must therefore check again what it knows about the devices.
    pub(super) fn come_to_rest(
        &mut self,
        released: Released,
    ) -> Result<(RestingMachine, Afterwards), Restless> {
        if self.unfinished_snapshot.is_some() {
            return Err(Restless::Saving);
        }
        if self.has_debugger() {
            return Err(Restless::Debugged);
        }
        let afterwards = match self.phase {
            Phase::Running(_) => Afterwards::Run,
            Phase::Paused(_) => Afterwards::StayPaused,
            Phase::Saving(_) if self.has_unknown_owner() => {
                return Err(Restless::Unchanged(MachineError::OwnerUnknown));
            }
            Phase::Saving(_) => return Err(Restless::Saving),
            Phase::Planned(_) | Phase::Created(_) | Phase::Stopped(..) => {
                return Err(Restless::State(self.state()));
            }
        };
        // On failure the VM has stopped, which the match below detects.
        let _ = self.act(Action::Pause);
        // The guest may have powered off immediately before the pause.
        self.process_events();
        if released == Released::Removed {
            self.remove_all_ejected();
        }
        let machine = match self.take_phase() {
            Phase::Paused(machine) => machine,
            // The guest panicked immediately before the pause.
            Phase::Saving(mut saving) => {
                saving.afterwards = afterwards;
                self.phase = Phase::Saving(saving);
                return Err(Restless::Saving);
            }
            phase => {
                self.phase = phase;
                return Err(Restless::State(self.state()));
            }
        };
        match machine.rest() {
            Ok(machine) => Ok((machine, afterwards)),
            Err((
                machine,
                error @ (MachineError::DeviceStuck { .. } | MachineError::VhostNotStopped { .. }),
            )) => {
                self.phase = Phase::Paused(machine);
                self.go_on(afterwards);
                Err(Restless::Unchanged(error))
            }
            Err((machine, error)) => {
                // The end of the VM writes the last data of the guest to the overlays.
                self.phase = Phase::Paused(machine);
                self.end(StopReason::Failed, Some(error));
                Err(Restless::Ended)
            }
        }
    }
}
