//! Pauses that wait for a memory server while the control thread serves its clients.
//!
//! Every operation that needs paused vCPUs pauses them itself, and waits. A vCPU that waits for
//! missing memory can make this take as long as the time limit of the memory server. A caller with
//! other work therefore calls [`Vm::begin_pause`] first, and repeats the call until the operation
//! would no longer wait. See decision 0235.

use super::{Phase, Vm};
use crate::PauseProgress;

impl Vm {
    /// Begins a pause of the guest if it could wait for a memory server, and returns whether an
    /// operation that pauses the guest would still wait. The caller repeats the call at short
    /// intervals, performs the operation as soon as the pause is complete, and then calls
    /// [`Self::end_unused_pause`].
    ///
    /// The state of the VM remains [`Running`](super::VmState::Running) until the operation. All
    /// other operations are possible in the meantime.
    pub fn begin_pause(&mut self) -> PauseProgress {
        // The debugger has its own rules for pauses.
        if self.has_debugger() {
            return PauseProgress::Complete;
        }
        match &mut self.phase {
            Phase::Running(machine) => machine.begin_pause(),
            _ => PauseProgress::Complete,
        }
    }

    /// Lets the guest continue if the operation after [`Self::begin_pause`] has not used the pause,
    /// for example because its parameters were invalid. Has no effect otherwise.
    pub fn end_unused_pause(&mut self) {
        if self.has_begun_pause() {
            self.with_paused_vcpus(|_| {});
        }
    }

    /// Returns whether a pause was begun, and no operation has used it yet.
    fn has_begun_pause(&self) -> bool {
        matches!(&self.phase, Phase::Running(machine) if machine.has_begun_pause())
    }
}
