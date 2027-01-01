//! The requests to a vCPU thread, and the pause of its vCPU.
//!
//! A pause is a request and then an interruption: a vCPU that is interrupted without a request
//! continues. The vCPU is paused once its thread has responded. Until the next
//! [`Requests::resume`], the thread does not run it.

use std::hint::spin_loop;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Instant;

use kiln_hypervisor::{
    ClockReading, HypervisorError, VcpuAvailability, VcpuClock, VcpuInterrupter, VcpuState,
};

use super::running::Requested;
use crate::synchronization::{Receiver, Sender, channel};
use crate::vcpus::{PAUSE_DELAY, PAUSE_POLL_TIME, Preparation, Visit};

/// A request to a vCPU thread. The thread ends when no more requests are possible.
pub(super) enum Request {
    /// Run the vCPU.
    Resume,
    /// Pause the vCPU, and respond.
    Pause,
    /// Pause the vCPU, respond, and then report [`VcpuEventKind::Excluded`].
    ///
    /// [`VcpuEventKind::Excluded`]: crate::vcpus::VcpuEventKind::Excluded
    Exclude,
    /// Restore the initial state, prepare the vCPU, and respond.
    Reset(Option<Preparation>),
    /// Send the state, and the clock at this time.
    Save(Sender<SavedState>, ClockReading),
    /// Restore this state, and respond.
    Restore(Box<VcpuState>),
    /// Withhold the vCPU from the guest, or make it available again, and respond.
    SetAvailability(VcpuAvailability),
    /// Set the clock to the value that it had at this time, and respond.
    SetClock(VcpuClock, ClockReading),
    /// Call this function with the vCPU.
    Visit(Visit),
}

/// The state of a vCPU and its clock, or the error of the host.
pub(super) type SavedState = Result<(VcpuState, VcpuClock), HypervisorError>;

/// The response to a completed request. The vCPU is not running.
pub(super) type Response = Result<(), HypervisorError>;

/// The requests to a thread, as its handle sends them.
pub(super) struct Requests {
    /// The sender of requests. It is `None` after [`Self::close`].
    sender: Option<Sender<Request>>,
    /// The responses to all requests except [`Request::Resume`], [`Request::Save`] and
    /// [`Request::Visit`].
    responses: Receiver<Response>,
    /// Interrupts the vCPU. It is `None` until the thread is ready.
    interrupter: Option<Box<dyn VcpuInterrupter>>,
    /// The last request about the execution of the vCPU.
    execution: Execution,
}

/// The last request about the execution of a vCPU. The vCPU may also have stopped by itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Execution {
    /// The vCPU is paused.
    Paused,
    /// The vCPU was resumed.
    Resumed,
    /// A pause was requested, and the thread has not responded yet.
    Pausing,
}

impl Requests {
    /// Returns the requests to a paused vCPU, and the side of its thread.
    pub(super) fn new() -> (Self, Requested) {
        let (sender, requests) = channel();
        let (response_sender, responses) = channel();
        let handle = Self {
            sender: Some(sender),
            responses,
            interrupter: None,
            execution: Execution::Paused,
        };
        (handle, Requested::new(requests, response_sender))
    }

    /// Uses this interrupter. No vCPU may run earlier.
    pub(super) fn set_interrupter(&mut self, interrupter: Box<dyn VcpuInterrupter>) {
        self.interrupter = Some(interrupter);
    }

    /// Sends a request. Returns `false` if the thread has ended.
    pub(super) fn send(&self, request: Request) -> bool {
        let sender = self.sender.as_ref();
        sender.is_some_and(|sender| sender.send(request).is_ok())
    }

    /// Waits for the response to a request that is not about the execution of the vCPU. Returns
    /// `None` if the thread has ended.
    pub(super) fn wait_for_response(&self) -> Option<Response> {
        self.responses.recv().ok()
    }

    /// Ends the requests. The thread ends when it next checks for one.
    pub(super) fn close(&mut self) {
        self.sender = None;
    }

    /// Returns whether the vCPU was resumed since the last pause. It may have stopped by itself.
    pub(super) fn is_resumed(&self) -> bool {
        self.execution != Execution::Paused
    }

    /// Resumes the vCPU. Returns `false` if the thread has ended.
    pub(super) fn resume(&mut self) -> bool {
        self.execution = Execution::Resumed;
        self.send(Request::Resume)
    }

    /// Sends a request for a pause, and interrupts the vCPU. Has no effect if the vCPU is paused,
    /// or if a pause was already requested. Returns `None` if the thread has ended.
    pub(super) fn interrupt_for(&mut self, request: Request) -> Option<Response> {
        if self.execution != Execution::Resumed {
            return Some(Ok(()));
        }
        // The vCPU continues if it is interrupted before the request has arrived.
        if !self.send(request) {
            return None;
        }
        self.execution = Execution::Pausing;
        Some(self.interrupt())
    }

    /// Waits for the requested pause, if any. Calls `on_delay` repeatedly if it exceeds the
    /// expected time. Returns `false` at the deadline, or if the thread has ended.
    pub(super) fn wait_until_paused(
        &mut self,
        deadline: Instant,
        mut on_delay: impl FnMut(),
    ) -> bool {
        if self.execution != Execution::Pausing {
            return true;
        }
        if self.has_paused_soon() {
            self.execution = Execution::Paused;
            return true;
        }
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.responses.recv_timeout(left.min(PAUSE_DELAY)) {
                // A pause cannot fail.
                Ok(_) => {
                    self.execution = Execution::Paused;
                    return true;
                }
                Err(RecvTimeoutError::Timeout) if left > PAUSE_DELAY => on_delay(),
                Err(_) => return false,
            }
        }
    }

    /// Waits for the requested pause until this time, and returns whether the thread still has to
    /// respond. A thread that has ended does not.
    pub(super) fn is_pausing_after(&mut self, time: Instant) -> bool {
        if self.execution != Execution::Pausing {
            return false;
        }
        let left = time.saturating_duration_since(Instant::now());
        if !left.is_zero() && self.has_paused_soon() {
            self.execution = Execution::Paused;
            return false;
        }
        let response = self.responses.recv_timeout(left);
        if response.is_ok() {
            // A pause cannot fail.
            self.execution = Execution::Paused;
        }
        matches!(response, Err(RecvTimeoutError::Timeout))
    }

    /// Polls for the response to a pause request. Returns whether it has arrived.
    fn has_paused_soon(&self) -> bool {
        let start = Instant::now();
        while start.elapsed() < PAUSE_POLL_TIME {
            // A pause cannot fail.
            if self.responses.try_recv().is_ok() {
                return true;
            }
            spin_loop();
        }
        false
    }

    /// Interrupts the thread, so that it checks for requests.
    pub(super) fn interrupt(&self) -> Result<(), HypervisorError> {
        self.interrupter
            .as_ref()
            .map_or(Ok(()), |interrupter| interrupter.interrupt())
    }
}
