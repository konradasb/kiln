//! A test of the reaction to a loss of memory.

use std::sync::Arc;

use kiln_lab_files::lab_kernel;
use kiln_spec::{SerialOutput, VmSpec};

use super::*;
use crate::{Action, VmState};

/// Returns the event for a loss of memory.
fn loss() -> MachineEvent {
    MachineEvent::MemoryLost {
        source: Arc::new(MemoryError::FileLost),
    }
}

/// The memory of a restored guest can be lost while the guest reboots. The next guest does not
/// need it.
#[test]
#[ignore = "needs a lab host"]
fn a_loss_before_a_reboot_does_not_stop_the_next_guest() {
    let mut spec = VmSpec::default();
    spec.boot.kernel = Some(lab_kernel());
    spec.serial.output = SerialOutput::None;
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    let memory = vm.memory().unwrap().clone();
    memory.declare_lost(Arc::new(MemoryError::FileLost));
    vm.reboot();
    vm.take_event(loss());
    assert_eq!(vm.state(), VmState::Running);

    memory.declare_lost(Arc::new(MemoryError::FileLost));
    vm.take_event(loss());
    assert_eq!(vm.stop_cause().unwrap().reason, StopReason::Failed);
}
