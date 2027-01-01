//! Pauses that wait for a memory server while the control thread serves its clients.
//!
//! Every operation that needs paused vCPUs pauses them itself, and waits. A vCPU that waits for
//! missing memory can make this take as long as the time limit of the memory server. A caller with
//! other work therefore calls [`Vm::begin_pause`] first, and repeats the call until the operation
//! would no longer wait. See decision 0235.

use super::{Phase, Vm};
use crate::PauseProgress;
use crate::machine::Parts;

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

    /// Calls a function that changes the memory of the hypervisor, or that waits for a device which
    /// does so. Returns `None` if there is no machine. The VM may have stopped afterwards.
    ///
    /// KVM waits for all running vCPUs during such a change. While memory is missing, they can wait
    /// for it, so they are paused. After a loss of the memory, this thread could otherwise not stop
    /// them.
    pub(super) fn change_memory<T>(&mut self, change: impl FnOnce(&mut Parts) -> T) -> Option<T> {
        let is_running = matches!(self.phase, Phase::Running(_));
        if is_running && self.parts().is_some_and(Parts::is_restoring) {
            let mut result = None;
            self.with_paused_vcpus(|parts| result = Some(change(parts)));
            return result;
        }
        self.parts_mut().map(change)
    }

    /// Returns whether a pause was begun, and no operation has used it yet.
    pub(super) fn has_begun_pause(&self) -> bool {
        matches!(&self.phase, Phase::Running(machine) if machine.has_begun_pause())
    }
}
