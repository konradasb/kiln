//! The side of a vCPU thread that runs the vCPU, and processes the requests of its handle.

use std::sync::Arc;

use kiln_hypervisor::{ClockReading, Vcpu, VcpuState};

use super::requests::{Request, Response, SavedState};
use super::running::{Pause, Requested};
use crate::Devices;
use crate::vcpus::{EventListener, Preparation, VcpuEvent, VcpuEventKind};

/// The data of the thread.
pub(super) struct VcpuLoop {
    /// The index of the vCPU.
    pub(super) vcpu_index: usize,
    /// The vCPU.
    pub(super) vcpu: Box<dyn Vcpu>,
    /// The state at the start of the thread.
    pub(super) initial_state: VcpuState,
    /// The devices of the guest.
    pub(super) devices: Arc<Devices>,
    /// The receiver of vCPU events.
    pub(super) listener: EventListener,
    /// The requests to the thread.
    pub(super) requested: Requested,
}

impl VcpuLoop {
    /// Processes requests until no more are possible.
    pub(super) fn wait_and_run(mut self) {
        while let Some(request) = self.requested.next() {
            let pause = match request {
                Request::Resume => {
                    self.vcpu.report_pause();
                    let (vcpu, devices) = (&mut self.vcpu, &*self.devices);
                    self.requested.run_until_pause(|| vcpu.run(devices))
                }
                // The vCPU had already stopped by itself.
                Request::Pause => Pause::Requested(Ok(())),
                Request::Exclude => Pause::Excluded,
                Request::Reset(preparation) => Pause::Requested(self.reset(preparation)),
                Request::Save(state, at) => {
                    // There is no receiver if another vCPU has failed.
                    let _ = state.send(self.save(&at));
                    continue;
                }
                Request::Visit(visit) => {
                    visit(&*self.vcpu);
                    continue;
                }
                Request::Restore(state) => {
                    // A reset must not give the guest the processor of a new vCPU.
                    self.initial_state.adopt_processor(&state);
                    Pause::Requested(self.vcpu.set_state(&state))
                }
                Request::SetAvailability(availability) => {
                    Pause::Requested(self.vcpu.set_availability(availability))
                }
                Request::SetClock(clock, at) => Pause::Requested(self.vcpu.set_clock(&clock, &at)),
            };
            if !self.requested.end(pause, |kind| self.report(kind)) {
                return;
            }
        }
    }

    /// Reports an event of the vCPU, which does not run after it.
    fn report(&self, kind: VcpuEventKind) {
        (self.listener)(VcpuEvent {
            vcpu_index: self.vcpu_index,
            kind,
        });
    }

    /// Restores the initial state of the vCPU, and prepares it.
    fn reset(&self, preparation: Option<Preparation>) -> Response {
        self.vcpu.set_state(&self.initial_state)?;
        preparation.map_or(Ok(()), |prepare| prepare(&*self.vcpu))
    }

    /// Returns the state of the vCPU, and its clock at this time.
    fn save(&self, at: &ClockReading) -> SavedState {
        // The clock contains the deadline of the timer, and the state its pending interrupt. If the
        // timer expires between the two reads, both contain it, and the guest receives one
        // additional interrupt. In the reverse order, neither would contain it, and a guest that
        // waits for the timer would hang.
        let clock = self.vcpu.clock(at)?;
        Ok((self.vcpu.state()?, clock))
    }
}
