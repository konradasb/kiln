//! The metrics of the state of a VM.
//!
//! The process of a VM exports them together with its other metrics. A killed process cannot export
//! anything, so `kiln metrics` writes these metrics in its place.

use kiln_api::{StopReason, Vm, VmState};
use kiln_metrics::Exposition;

/// All states.
const STATES: [VmState; 4] = [
    VmState::Created,
    VmState::Running,
    VmState::Paused,
    VmState::Stopped,
];

/// All reasons of a stop.
const STOP_REASONS: [StopReason; 7] = [
    StopReason::PoweredOff,
    StopReason::Rebooted,
    StopReason::Crashed,
    StopReason::Killed,
    StopReason::Failed,
    StopReason::Migrated,
    StopReason::Deadline,
];

/// Writes the state of the VM with this name, and the reason for its stop if it has stopped.
///
/// Every state and every reason has a sample, also with the value 0. The time series therefore
/// exist from the start of the VM, and a restart sets the reason to 0 again.
pub(crate) fn write_state(
    document: &mut Exposition,
    name: &str,
    state: VmState,
    stop_reason: Option<StopReason>,
) {
    let vm = ("vm", name);
    let mut states = document.gauge("kiln_vm_state", "1 for the current state of the VM.");
    for other in STATES {
        let is_current = u64::from(other == state);
        states.sample(&[vm, ("state", &other.to_string())], is_current);
    }
    let mut reasons = document.gauge(
        "kiln_vm_stop_reason",
        "1 for the reason why the VM has stopped.",
    );
    for reason in STOP_REASONS {
        let is_current = u64::from(Some(reason) == stop_reason);
        reasons.sample(&[vm, ("reason", &reason.to_string())], is_current);
    }
}

/// Returns the metrics of a VM whose process was killed: only its state, and the reason for the
/// stop.
pub(crate) fn document_without_process(vm: &Vm) -> String {
    let mut document = Exposition::default();
    let stop_reason = vm.stop.as_ref().map(|stop| stop.reason);
    write_state(&mut document, &vm.name, vm.state, stop_reason);
    document.into_text()
}

#[cfg(test)]
mod tests;
