//! The thread of one vCPU.

use std::convert::Infallible;
use std::fmt::{self, Debug, Formatter};
use std::hint::spin_loop;
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::Instant;

use kiln_confinement::Confinement;
use kiln_hypervisor::{ClockReading, VcpuAvailability, VcpuClock, VcpuState};
use kiln_hypervisor::{HypervisorError, StatisticsSource, Vcpu, VcpuInterrupter, VcpuStop};
use kiln_thread::{IdleThread, processor_time_of_thread};

use super::{EventListener, PAUSE_DELAY, PAUSE_POLL_TIME};
use super::{Preparation, Visit};
use super::{VcpuActivity, VcpuEvent, VcpuEventKind, VcpuThreadError};
use crate::Devices;
use crate::prepared_threads::start_thread;

/// A request to a vCPU thread. The thread ends when no more requests are possible.
enum Request {
    /// Run the vCPU.
    Resume,
    /// Pause the vCPU, and respond.
    Pause,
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
type SavedState = Result<(VcpuState, VcpuClock), HypervisorError>;

/// The response to a completed request. The vCPU is not running.
type Response = Result<(), HypervisorError>;

/// Starts a thread.
type ThreadStart = Box<dyn FnOnce() -> io::Result<JoinHandle<()>> + Send>;

/// A thread that may not be ready yet, and can only receive the state to restore.
#[must_use = "the thread cannot be used before `wait_until_ready` or `into_thread`"]
pub(super) struct StartingThread(VcpuThread);

/// The handle of the thread of a vCPU.
pub(super) struct VcpuThread {
    /// The index of the vCPU.
    vcpu_index: usize,
    /// The sender of requests. It is `None` only during the drop.
    requests: Option<Sender<Request>>,
    /// The responses to all requests except [`Request::Resume`], [`Request::Save`] and
    /// [`Request::Visit`].
    responses: Receiver<Response>,
    /// Receives the interrupter when the thread is ready. It is `None` afterwards.
    ready: Option<Receiver<Result<Box<dyn VcpuInterrupter>, VcpuThreadError>>>,
    /// Interrupts the vCPU. It is `None` until the thread is ready.
    interrupter: Option<Box<dyn VcpuInterrupter>>,
    /// Disconnected when the thread has read the initial state of the vCPU, and waits for requests.
    /// It is `None` after the first wait.
    started: Option<Receiver<Infallible>>,
    /// Starts the thread. It is `None` afterwards.
    start: Option<ThreadStart>,
    /// The source of the statistics of the vCPU, unless the host has none.
    statistics: Option<Box<dyn StatisticsSource>>,
    /// The last request about the execution of the vCPU.
    execution: Execution,
    /// Whether the guest can use the vCPU.
    availability: VcpuAvailability,
    /// The thread, if it was started and is responsive.
    handle: Option<JoinHandle<()>>,
    /// The devices of the guest. The thread must not own the last reference to them: some devices
    /// remove files on drop, which the confinement of the thread forbids.
    _devices: Arc<Devices>,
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

impl StartingThread {
    /// Creates a thread that is not started yet, and will then wait for requests. Uses the idle
    /// thread, if there is one.
    pub(super) fn new(
        idle: Option<IdleThread>,
        vcpu_index: usize,
        mut vcpu: Box<dyn Vcpu>,
        devices: Arc<Devices>,
        listener: EventListener,
        confinement: Arc<Confinement>,
    ) -> Self {
        let (request_sender, requests) = channel();
        let (responses, response_receiver) = channel();
        let (ready_sender, ready) = channel();
        let (started_sender, started) = channel();
        let devices_of_thread = Arc::clone(&devices);
        let statistics = vcpu.statistics();
        let body = move || {
            let result = vcpu
                .attach_to_thread()
                .map_err(|source| VcpuThreadError::Interrupt { vcpu_index, source })
                .and_then(|interrupter| {
                    confinement.apply()?;
                    Ok(interrupter)
                });
            let is_ready = result.is_ok();
            // Without a receiver, there will be no requests either.
            let _ = ready_sender.send(result);
            if !is_ready {
                return;
            }
            // This takes 0.1 ms, for which no other thread needs to wait.
            let initial_state = match vcpu.state() {
                Ok(state) => state,
                Err(error) => {
                    let kind = VcpuEventKind::Failed(error);
                    return listener(VcpuEvent { vcpu_index, kind });
                }
            };
            drop(started_sender);
            VcpuLoop {
                vcpu_index,
                vcpu,
                initial_state,
                devices: devices_of_thread,
                listener,
                requests,
                responses,
            }
            .wait_and_run();
        };
        let start = move || start_thread(idle, &format!("vcpu{vcpu_index}"), body);
        Self(VcpuThread {
            vcpu_index,
            requests: Some(request_sender),
            responses: response_receiver,
            ready: Some(ready),
            interrupter: None,
            started: Some(started),
            start: Some(Box::new(start)),
            statistics,
            execution: Execution::Paused,
            availability: VcpuAvailability::default(),
            handle: None,
            _devices: devices,
        })
    }

    /// Sends a state to restore, which the vCPU does as soon as the thread is ready.
    pub(super) fn request_restore(&self, state: VcpuState) -> Result<(), VcpuThreadError> {
        self.0.ask(Request::Restore(Box::new(state)))
    }

    /// Starts the thread.
    pub(super) fn start(&mut self) -> Result<(), VcpuThreadError> {
        self.0.start()
    }

    /// Waits until the thread can be interrupted and is confined.
    pub(super) fn wait_until_ready(self) -> Result<VcpuThread, VcpuThreadError> {
        let mut thread = self.0;
        thread.wait_until_ready()?;
        Ok(thread)
    }

    /// Returns the handle without waiting for the thread.
    pub(super) fn into_thread(self) -> VcpuThread {
        self.0
    }
}

impl VcpuThread {
    /// Starts the thread, if it was not started yet.
    pub(super) fn start(&mut self) -> Result<(), VcpuThreadError> {
        if let Some(start) = self.start.take() {
            let vcpu_index = self.vcpu_index;
            let handle = start().map_err(|source| VcpuThreadError::Start { vcpu_index, source })?;
            self.handle = Some(handle);
        }
        Ok(())
    }

    /// Waits until the thread can be interrupted and is confined. No vCPU may run earlier.
    pub(super) fn wait_until_ready(&mut self) -> Result<(), VcpuThreadError> {
        self.start()?;
        if let Some(ready) = &self.ready {
            let interrupter = ready.recv().map_err(|_| self.unresponsive())??;
            self.interrupter = Some(interrupter);
        }
        self.ready = None;
        Ok(())
    }

    /// Waits until the thread makes no more system calls for its vCPU, except for requests.
    pub(super) fn wait_until_started(&mut self) -> Result<(), VcpuThreadError> {
        self.start()?;
        if let Some(started) = self.started.take() {
            // The channel transfers no messages. If the thread has failed, the next request fails.
            let _ = started.recv();
        }
        Ok(())
    }

    /// Returns the activity of the vCPU.
    pub(super) fn activity(&self) -> VcpuActivity {
        let statistics = self.statistics.as_ref();
        VcpuActivity {
            time: self.handle.as_ref().and_then(processor_time_of_thread),
            statistics: statistics
                .and_then(|source| source.read().ok())
                .unwrap_or_default(),
        }
    }

    /// Returns whether the vCPU was resumed since the last pause. It may have stopped by itself.
    pub(super) fn is_resumed(&self) -> bool {
        self.execution != Execution::Paused
    }

    /// Resumes the vCPU.
    pub(super) fn resume(&mut self) -> Result<(), VcpuThreadError> {
        self.execution = Execution::Resumed;
        self.ask(Request::Resume)
    }

    /// Requests a pause of the vCPU without waiting for it. Has no effect if the vCPU is paused, or
    /// if a pause was already requested.
    pub(super) fn request_pause(&mut self) -> Result<(), VcpuThreadError> {
        if self.execution != Execution::Resumed {
            return Ok(());
        }
        self.ask(Request::Pause)?;
        self.execution = Execution::Pausing;
        self.interrupt()
            .map_err(|source| VcpuThreadError::Interrupt {
                vcpu_index: self.vcpu_index,
                source,
            })
    }

    /// Waits for the requested pause, if any. After the time limit, the thread counts as
    /// unresponsive, and is never joined.
    pub(super) fn wait_until_paused(
        &mut self,
        deadline: Instant,
        mut on_delay: impl FnMut(),
    ) -> Result<(), VcpuThreadError> {
        if self.execution != Execution::Pausing {
            return Ok(());
        }
        if self.has_paused_soon() {
            self.execution = Execution::Paused;
            return Ok(());
        }
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.responses.recv_timeout(left.min(PAUSE_DELAY)) {
                // A pause cannot fail.
                Ok(_) => {
                    self.execution = Execution::Paused;
                    return Ok(());
                }
                Err(RecvTimeoutError::Timeout) if left > PAUSE_DELAY => on_delay(),
                Err(_) => {
                    self.handle = None;
                    return Err(self.unresponsive());
                }
            }
        }
    }

    /// Waits for the requested pause until this time, and returns whether the thread still has to
    /// respond. A thread that has ended does not: [`Self::wait_until_paused`] returns its error.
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

    /// Requests the initial state of a paused vCPU without waiting for it.
    pub(super) fn request_reset(
        &self,
        preparation: Option<Preparation>,
    ) -> Result<(), VcpuThreadError> {
        self.ask(Request::Reset(preparation))
    }

    /// Waits for the requested reset, which does not depend on other threads and is therefore
    /// short.
    pub(super) fn wait_until_reset(&self) -> Result<(), VcpuThreadError> {
        let response = self.responses.recv().map_err(|_| self.unresponsive())?;
        response.map_err(|source| VcpuThreadError::Reset {
            vcpu_index: self.vcpu_index,
            source,
        })
    }

    /// Requests the state of a paused vCPU. Returns the receiver for it.
    pub(super) fn request_state(
        &self,
        at: ClockReading,
    ) -> Result<Receiver<SavedState>, VcpuThreadError> {
        let (sender, state) = channel();
        self.ask(Request::Save(sender, at))?;
        Ok(state)
    }

    /// Waits for the requested state.
    pub(super) fn wait_for_state(
        &self,
        state: &Receiver<SavedState>,
    ) -> Result<(VcpuState, VcpuClock), VcpuThreadError> {
        let state = state.recv().map_err(|_| self.unresponsive())?;
        state.map_err(|source| VcpuThreadError::Save {
            vcpu_index: self.vcpu_index,
            source,
        })
    }

    /// Calls a function with the paused vCPU in the thread, and returns the result.
    pub(super) fn visit<T: Send + 'static>(
        &self,
        visit: impl FnOnce(&dyn Vcpu) -> T + Send + 'static,
    ) -> Result<T, VcpuThreadError> {
        let (sender, result) = channel();
        self.ask(Request::Visit(Box::new(move |vcpu| {
            // The receiver waits below.
            let _ = sender.send(visit(vcpu));
        })))?;
        result.recv().map_err(|_| self.unresponsive())
    }

    /// Withholds a paused vCPU from the guest, or makes it available again, without waiting for it.
    /// Returns whether this is a change, for which the caller must then wait.
    pub(super) fn request_availability(
        &mut self,
        availability: VcpuAvailability,
    ) -> Result<bool, VcpuThreadError> {
        if self.availability == availability {
            return Ok(false);
        }
        self.wait_until_ready()?;
        self.ask(Request::SetAvailability(availability))?;
        self.availability = availability;
        Ok(true)
    }

    /// Waits for the requested change of the availability.
    pub(super) fn wait_for_availability(&self) -> Result<(), VcpuThreadError> {
        let response = self.responses.recv().map_err(|_| self.unresponsive())?;
        response.map_err(|source| VcpuThreadError::Withhold {
            vcpu_index: self.vcpu_index,
            source,
        })
    }

    /// Requests a change of the clock of a paused vCPU without waiting for it.
    pub(super) fn request_clock_change(
        &self,
        clock: VcpuClock,
        at: ClockReading,
    ) -> Result<(), VcpuThreadError> {
        self.ask(Request::SetClock(clock, at))
    }

    /// Waits for the requested restore of the state or the clock.
    pub(super) fn wait_until_restored(&self) -> Result<(), VcpuThreadError> {
        let response = self.responses.recv().map_err(|_| self.unresponsive())?;
        response.map_err(|source| VcpuThreadError::Restore {
            vcpu_index: self.vcpu_index,
            source,
        })
    }

    /// Ends the thread. All later requests fail.
    #[cfg(test)]
    pub(super) fn end(&mut self) {
        self.requests = None;
        self.interrupt().unwrap();
    }

    /// Sends a request to the thread.
    fn ask(&self, request: Request) -> Result<(), VcpuThreadError> {
        self.requests
            .as_ref()
            .and_then(|requests| requests.send(request).ok())
            .ok_or_else(|| self.unresponsive())
    }

    /// Interrupts the thread, so that it checks for requests.
    fn interrupt(&self) -> Result<(), HypervisorError> {
        self.interrupter
            .as_ref()
            .map_or(Ok(()), |interrupter| interrupter.interrupt())
    }

    /// Returns the error for a thread that does not respond.
    fn unresponsive(&self) -> VcpuThreadError {
        VcpuThreadError::Unresponsive {
            vcpu_index: self.vcpu_index,
        }
    }
}

impl Debug for VcpuThread {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VcpuThread")
            .field("vcpu_index", &self.vcpu_index)
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}

impl Drop for VcpuThread {
    fn drop(&mut self) {
        // The thread ends when it next checks for a request. A thread that is not ready yet does so
        // without an interruption, because it does not run the guest.
        self.requests = None;
        if (self.ready.is_some() || self.interrupt().is_ok())
            && let Some(handle) = self.handle.take()
        {
            // This fails if the thread has panicked, which has already been reported.
            let _ = handle.join();
        }
    }
}

/// The data of the thread.
struct VcpuLoop {
    /// The index of the vCPU.
    vcpu_index: usize,
    /// The vCPU.
    vcpu: Box<dyn Vcpu>,
    /// The state at the start of the thread.
    initial_state: VcpuState,
    /// The devices of the guest.
    devices: Arc<Devices>,
    /// The receiver of vCPU events.
    listener: EventListener,
    /// The receiver of requests.
    requests: Receiver<Request>,
    /// The sender of responses.
    responses: Sender<Response>,
}

/// The reason why a vCPU is not running.
enum Pause {
    /// A request was completed, with this response.
    Requested(Response),
    /// The vCPU stopped by itself.
    ByItself(VcpuEventKind),
    /// No more requests are possible.
    Ended,
}

impl VcpuLoop {
    /// Processes requests until no more are possible.
    fn wait_and_run(mut self) {
        while let Ok(request) = self.requests.recv() {
            let pause = match request {
                Request::Resume => self.run(),
                // The vCPU had already stopped by itself.
                Request::Pause => Pause::Requested(Ok(())),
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
                Pause::ByItself(kind) => (self.listener)(VcpuEvent {
                    vcpu_index: self.vcpu_index,
                    kind,
                }),
                Pause::Ended => return,
            }
        }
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
