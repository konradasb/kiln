//! The requests to a vCPU thread as the thread receives them, and the execution of the vCPU until
//! the next pause.

use std::sync::mpsc::TryRecvError;

use kiln_hypervisor::{HypervisorError, VcpuStop};

use super::requests::{Request, Response};
use crate::synchronization::{Receiver, Sender};
use crate::vcpus::VcpuEventKind;

/// The requests to the thread, and its responses.
pub(super) struct Requested {
    /// The receiver of requests.
    requests: Receiver<Request>,
    /// The sender of responses.
    responses: Sender<Response>,
}

/// The reason why a vCPU is not running.
pub(super) enum Pause {
    /// A request was completed, with this response.
    Requested(Response),
    /// The guest may no longer use the vCPU.
    Excluded,
    /// The vCPU stopped by itself.
    ByItself(VcpuEventKind),
    /// No more requests are possible.
    Ended,
}

impl Requested {
    /// Returns the side of the thread of these channels.
    pub(super) fn new(requests: Receiver<Request>, responses: Sender<Response>) -> Self {
        Self {
            requests,
            responses,
        }
    }

    /// Waits for the next request while the vCPU does not run. Returns `None` if no more requests
    /// are possible.
    pub(super) fn next(&self) -> Option<Request> {
        self.requests.recv().ok()
    }

    /// Calls `run` for the vCPU until a request for a pause or until the vCPU stops by itself.
    pub(super) fn run_until_pause(
        &self,
        mut run: impl FnMut() -> Result<VcpuStop, HypervisorError>,
    ) -> Pause {
        loop {
            match run() {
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

    /// Informs the handle of a pause, and calls `report` for an event. Returns whether more
    /// requests are possible.
    pub(super) fn end(&self, pause: Pause, report: impl FnOnce(VcpuEventKind)) -> bool {
        match pause {
            Pause::Requested(response) => {
                // There is no receiver if another vCPU did not respond.
                let _ = self.responses.send(response);
            }
            Pause::Excluded => {
                // The receiver of the event expects the response.
                let _ = self.responses.send(Ok(()));
                report(VcpuEventKind::Excluded);
            }
            // A later request for a pause receives its response from the waiting thread.
            Pause::ByItself(kind) => report(kind),
            Pause::Ended => return false,
        }
        true
    }
}
