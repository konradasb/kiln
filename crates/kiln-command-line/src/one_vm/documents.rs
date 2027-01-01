//! The API documents that describe the VM.

use std::process;
use std::time::Duration;

use kiln_api::{Change, HostProcess, Problem, VmCpu, VmDeadline, VmDisk, VmMemory, WorkingSet};
use kiln_snapshot::PAGE_SIZE;
use kiln_spec::OnStop;
use kiln_units::ByteSize;
use kiln_vmm::{MachineError, MemoryState, Stop, StopReason, Vm, VmState};

use crate::failure::Failure;

/// Returns the event for a change of the state, if there was one.
///
/// A debugger can pause and resume the VM many times in a second. The VM therefore counts as paused
/// as long as the debugger is attached.
pub(super) fn change_between(before: VmState, had_debugger: bool, vm: &Vm) -> Option<Change> {
    let as_seen = |state, is_debugged| match state {
        VmState::Running if is_debugged => VmState::Paused,
        state => state,
    };
    let before = as_seen(before, had_debugger);
    // The first run is a start, with or without a debugger.
    let hides_runs = vm.has_debugger() && before != VmState::Created;
    match (before, as_seen(vm.state(), hides_runs)) {
        (before, now) if before == now => None,
        (VmState::Paused, VmState::Running) => Some(Change::Resumed),
        (_, VmState::Running) => Some(Change::Started),
        (_, VmState::Paused) => Some(Change::Paused),
        (_, VmState::Stopped) => stop_document(vm).map(|stop| Change::Stopped { stop }),
        // No VM returns to this state.
        (_, VmState::Created) => None,
    }
}

/// Returns the API document for the stop of a VM, if it has stopped.
fn stop_document(vm: &Vm) -> Option<kiln_api::Stop> {
    vm.stop_cause().map(|stop| kiln_api::Stop {
        reason: reason_document(stop.reason),
        problem: stop.error.as_ref().map(problem_document),
        exit_code: stop.exit_code,
    })
}

/// Returns the failure of a stopped VM that its process writes to the log at once. A process that
/// ends with the VM reports the failure at its end.
///
/// Lost writes to an overlay do not stop a VM, and are already in the log.
pub(super) fn failure_to_log(stop: &Stop, on_stop: Option<OnStop>) -> Option<Failure> {
    let has_failed = matches!(stop.reason, StopReason::Failed | StopReason::Crashed);
    if !has_failed || on_stop == Some(OnStop::Exit) {
        return None;
    }
    stop.error.as_ref().map(Failure::from)
}

/// Returns the API document for an error of the machine.
fn problem_document(error: &MachineError) -> Problem {
    let problem: Box<Problem> = Failure::from(error).into();
    *problem
}

/// Returns the API value for the reason for a stop.
pub(super) fn reason_document(reason: StopReason) -> kiln_api::StopReason {
    match reason {
        StopReason::PoweredOff => kiln_api::StopReason::PoweredOff,
        StopReason::Rebooted => kiln_api::StopReason::Rebooted,
        StopReason::Crashed => kiln_api::StopReason::Crashed,
        StopReason::Killed => kiln_api::StopReason::Killed,
        StopReason::Failed => kiln_api::StopReason::Failed,
        StopReason::Migrated => kiln_api::StopReason::Migrated,
        StopReason::Deadline => kiln_api::StopReason::Deadline,
    }
}

/// Returns the API document for the memory of a VM.
fn memory_document(state: MemoryState, size: ByteSize) -> VmMemory {
    let (state, missing) = match state {
        MemoryState::Resident => (kiln_api::MemoryState::Resident, None),
        MemoryState::Mapped => (kiln_api::MemoryState::Mapped, None),
        MemoryState::Restoring { missing } => (kiln_api::MemoryState::Restoring, Some(missing)),
    };
    VmMemory {
        state,
        missing,
        size: Some(size),
    }
}

/// Returns the API document for the deadline of a VM. A partial millisecond counts as a whole one,
/// because zero means that the deadline has passed.
fn deadline_document(time_left: Duration) -> VmDeadline {
    let time_left_ms = time_left.as_nanos().div_ceil(1_000_000);
    VmDeadline {
        time_left_ms: u64::try_from(time_left_ms).unwrap_or(u64::MAX),
    }
}

/// Returns the API value for the state of a VM.
pub(super) fn state_document(state: VmState) -> kiln_api::VmState {
    match state {
        VmState::Created => kiln_api::VmState::Created,
        VmState::Running => kiln_api::VmState::Running,
        VmState::Paused => kiln_api::VmState::Paused,
        VmState::Stopped => kiln_api::VmState::Stopped,
    }
}

/// Returns the API document for a VM.
pub(crate) fn document(vm: &Vm) -> kiln_api::Vm {
    kiln_api::Vm {
        name: vm.name().to_owned(),
        state: state_document(vm.state()),
        stop: stop_document(vm),
        panicked: vm.has_panicked(),
        memory: vm
            .memory_state()
            .map(|state| memory_document(state, vm.memory_size())),
        cpu: (vm.state() != VmState::Stopped).then(|| VmCpu {
            count: vm.vcpu_count(),
        }),
        deadline: vm.time_to_deadline().map(deadline_document),
        process: HostProcess { id: process::id() },
        addresses: vm.addresses().clone(),
        disks: vm
            .disk_sizes()
            .map(|(id, size)| (id.to_owned(), VmDisk { size }))
            .collect(),
        lost_writes: vm
            .lost_writes()
            .iter()
            .map(|(id, error)| (id.clone(), problem_document(error)))
            .collect(),
        spec: vm.spec().clone(),
    }
}

/// Returns the API document for a working set.
pub(super) fn working_set_document(working_set: &kiln_snapshot::WorkingSet) -> WorkingSet {
    let [read_size, written_size] = working_set
        .page_counts()
        .map(|count| ByteSize::from_bytes(count.saturating_mul(PAGE_SIZE)));
    WorkingSet {
        snapshot: working_set.snapshot.to_string(),
        read_size,
        written_size,
    }
}

#[cfg(test)]
mod tests {
    use kiln_error_codes::ErrorCode;

    use super::*;

    #[test]
    fn only_a_process_that_stays_logs_the_failure_of_its_vm_at_once() {
        let stop = |reason| Stop {
            reason,
            error: Some(MachineError::GuestPanicked),
            exit_code: None,
        };
        for reason in [StopReason::Crashed, StopReason::Failed] {
            for on_stop in [None, Some(OnStop::Stay)] {
                let failure = failure_to_log(&stop(reason), on_stop).unwrap();
                assert_eq!(failure.code, ErrorCode::GuestPanicked);
            }
            assert!(failure_to_log(&stop(reason), Some(OnStop::Exit)).is_none());
        }
        let powered_off = stop(StopReason::PoweredOff);
        assert!(failure_to_log(&powered_off, Some(OnStop::Stay)).is_none());
    }
}
