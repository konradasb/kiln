//! The creation of the vCPU threads of a machine.

use kiln_confinement::ThreadKind;
use kiln_hypervisor::Vcpu;
use kiln_memory::GuestMemory;
use kiln_spec::VmSpec;

use super::MachineError;
use super::board::Board;
use crate::events::EventSender;
use crate::vcpus::{PreparedVcpuThread, StartingVcpus};
use crate::{MachineEvent, VcpuEvent, VcpuEventKind};

/// Converts the failure of a vCPU to an event. The cause may be a loss of guest memory.
fn event_of_vcpu(event: VcpuEvent, memory: &GuestMemory) -> MachineEvent {
    let vcpu_index = event.vcpu_index;
    match event.kind {
        VcpuEventKind::Reset => MachineEvent::Reset,
        VcpuEventKind::TripleFault => MachineEvent::VcpuShutDown { vcpu_index },
        VcpuEventKind::PowerOff => MachineEvent::PowerOff,
        VcpuEventKind::Excluded => MachineEvent::VcpuReleased,
        VcpuEventKind::Trap(trap) => MachineEvent::VcpuTrapped { vcpu_index, trap },
        VcpuEventKind::Failed(source) => {
            let loss = source
                .is_unreadable_memory()
                .then(|| memory.declare_unreadable());
            match loss.flatten() {
                Some(source) => MachineEvent::MemoryLost { source },
                None => MachineEvent::VcpuFailed { vcpu_index, source },
            }
        }
    }
}

/// Prepares the threads of the vCPUs, without starting them. A filter cannot be extended later, so
/// a VM with hotplug has the one for PCI devices of the host from the beginning.
pub(super) fn new_vcpu_threads(
    spec: &VmSpec,
    prepared: Option<PreparedVcpuThread>,
    vcpus: Vec<Box<dyn Vcpu>>,
    board: &Board,
    events: EventSender,
) -> Result<StartingVcpus, MachineError> {
    let memory = board.memory().clone();
    let kind = if spec.host_devices.is_empty() && !spec.lifecycle.hotplug {
        ThreadKind::Vcpu
    } else {
        ThreadKind::PassthroughVcpu
    };
    Ok(StartingVcpus::new(
        prepared,
        kind,
        vcpus,
        &board.devices,
        move |event| {
            events.send(event_of_vcpu(event, &memory));
        },
    )?)
}
