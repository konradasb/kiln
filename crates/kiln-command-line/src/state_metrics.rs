//! The metrics of the state of a VM.
//!
//! The process of a VM exports its state together with its other metrics. A killed process cannot
//! export anything, so `kiln metrics` writes the state in its place. It also writes whether the
//! process has responded, which the process itself cannot report.

use kiln_api::{StopReason, VmState};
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
pub(crate) fn document_without_process(
    name: &str,
    state: VmState,
    stop_reason: Option<StopReason>,
) -> String {
    let mut document = Exposition::default();
    write_state(&mut document, name, state, stop_reason);
    document.into_text()
}

/// Returns the metrics of a VM whose process exists but does not respond.
pub(crate) fn document_of_unresponsive(name: &str) -> String {
    let mut document = Exposition::default();
    write_response(&mut document, name, false);
    document.into_text()
}

/// Adds the information that the process of a VM has responded to the metrics that it has returned.
/// A process without a VM has no metrics.
pub(crate) fn with_response(name: &str, text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut document = Exposition::default();
    write_response(&mut document, name, true);
    // The first sample of a time series counts, and a guest may have compromised the process.
    document.into_text() + text
}

/// Writes whether the process of a VM has responded.
fn write_response(document: &mut Exposition, name: &str, has_responded: bool) {
    document
        .gauge(
            "kiln_vm_process_responding",
            "1 if the VM process has answered kiln metrics, 0 if it exists but has not.",
        )
        .sample(&[("vm", name)], u64::from(has_responded));
}

#[cfg(test)]
mod tests;
