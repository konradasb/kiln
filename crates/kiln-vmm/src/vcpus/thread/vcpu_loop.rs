//! The side of a vCPU thread that runs the vCPU, and processes the requests of its handle.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};

use kiln_hypervisor::{ClockReading, Vcpu, VcpuState, VcpuStop};

use super::{Request, Response, SavedState};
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
    /// The receiver of requests.
    pub(super) requests: Receiver<Request>,
    /// The sender of responses.
    pub(super) responses: Sender<Response>,
}

/// The reason why a vCPU is not running.
enum Pause {
    /// A request was completed, with this response.
    Requested(Response),
    /// The guest may no longer use the vCPU.
    Excluded,
    /// The vCPU stopped by itself.
    ByItself(VcpuEventKind),
    /// No more requests are possible.
    Ended,
}

impl VcpuLoop {
    /// Processes requests until no more are possible.
    pub(super) fn wait_and_run(mut self) {
        while let Ok(request) = self.requests.recv() {
            let pause = match request {
                Request::Resume => self.run(),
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
            match pause {
                Pause::Requested(response) => {
                    // There is no receiver if another vCPU did not respond.
                    let _ = self.responses.send(response);
                }
                Pause::Excluded => {
                    // The receiver of the event expects the response.
                    let _ = self.responses.send(Ok(()));
                    self.report(VcpuEventKind::Excluded);
                }
                Pause::ByItself(kind) => self.report(kind),
                Pause::Ended => return,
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

    /// Runs the vCPU until a request or until it stops by itself.
    fn run(&mut self) -> Pause {
        self.vcpu.report_pause();
        loop {
            match self.vcpu.run(&*self.devices) {
                Ok(VcpuStop::Interrupted) => match self.requests.try_recv() {
                    Ok(Request::Pause) => return Pause::Requested(Ok(())),
                    Ok(Request::Exclude) => return Pause::Excluded,
                    Err(TryRecvError::Disconnected) => return Pause::Ended,
                    // The interruption was for a request that has already been processed. There are
                    // no other requests while the vCPU is running.
                    Ok(_) | Err(TryRecvError::Empty) => {}
                },
                Ok(VcpuStop::Reset) => return Pause::ByItself(VcpuEventKind::Reset),
                Ok(VcpuStop::TripleFault) => return Pause::ByItself(VcpuEventKind::TripleFault),
                Ok(VcpuStop::PowerOff) => return Pause::ByItself(VcpuEventKind::PowerOff),
                Ok(VcpuStop::Trap(trap)) => return Pause::ByItself(VcpuEventKind::Trap(trap)),
                Err(error) => return Pause::ByItself(VcpuEventKind::Failed(error)),
            }
        }
    }
}
