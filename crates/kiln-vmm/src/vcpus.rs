//! The vCPUs of a VM, each in its own thread.
//!
//! Either all vCPUs run or none does, and the types represent these states: [`PausedVcpus`] can
//! only be resumed, and [`RunningVcpus`] only paused. A drop of either ends the threads.
//!
//! A vCPU can also stop by itself, after a reset by the guest or an error. Its thread then sends a
//! [`VcpuEvent`] and waits, like a paused one.

mod begun_pause;
mod error;
#[cfg(all(test, target_arch = "aarch64"))]
mod tests;
mod thread;

use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_confinement::{Confinement, ThreadKind};
use kiln_debugger::Trap;
use kiln_hypervisor::{ClockReading, VcpuAvailability, VcpuClock, VcpuState};
use kiln_hypervisor::{HypervisorError, Statistic, Vcpu};
use kiln_thread::IdleThread;

use crate::Devices;
pub use begun_pause::PauseProgress;
pub use error::VcpuThreadError;
use thread::{StartingThread, VcpuThread};

/// The time limit for the pause of all vCPUs. A pause takes microseconds, unless the host is
/// overloaded.
pub(crate) const PAUSE_TIMEOUT: Duration = Duration::from_secs(5);

/// The additional time for the pause of vCPUs whose missing memory was released after the time
/// limit. A longer time would exceed the time until the kernel ends the process after a deadline.
pub(crate) const RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

/// The time after which a pause counts as delayed.
const PAUSE_DELAY: Duration = Duration::from_millis(100);

/// The time for which a thread polls for the pause of a vCPU before it sleeps. The pause usually
/// takes less time than the wake-up of a sleeping thread.
const PAUSE_POLL_TIME: Duration = Duration::from_micros(50);

/// The activity of a vCPU since its creation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VcpuActivity {
    /// The CPU time of the thread, including the guest. It is `None` for a thread that has ended.
    pub time: Option<Duration>,
    /// The statistics of the hypervisor. The list is empty if the host has none.
    pub statistics: Vec<Statistic>,
}

/// An event that a vCPU caused by itself.
#[derive(Debug)]
pub struct VcpuEvent {
    /// The index of the vCPU.
    pub vcpu_index: usize,
    /// The kind of the event.
    pub kind: VcpuEventKind,
}

/// The kind of an event. The vCPU does not run after it.
#[derive(Debug)]
pub enum VcpuEventKind {
    /// The vCPU reset the machine.
    Reset,
    /// The vCPU shut down after a triple fault.
    TripleFault,
    /// The vCPU powered off the machine.
    PowerOff,
    /// The vCPU reached a trap for a debugger.
    Trap(Trap),
    /// The vCPU failed.
    Failed(HypervisorError),
}

/// Receives the events of vCPUs. It is called in the vCPU threads, so it must not wait for them.
pub(crate) type EventListener = Arc<dyn Fn(VcpuEvent) + Send + Sync>;

/// Prepares the first vCPU for a boot.
pub(crate) type Preparation = Box<dyn FnOnce(&dyn Vcpu) -> Result<(), HypervisorError> + Send>;

/// Reads or changes a paused vCPU.
type Visit = Box<dyn FnOnce(&dyn Vcpu) + Send>;

/// The resources of the vCPU threads that are created before the VM.
#[derive(Debug)]
pub(crate) struct PreparedVcpuThread {
    /// The thread of the first vCPU.
    thread: IdleThread,
    /// The confinement of all vCPU threads, unless the VM requires another kind.
    confinement: Confinement,
}

impl PreparedVcpuThread {
    /// Starts the thread, and compiles the seccomp filter.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread, or if this process has reached its limit of open
    /// files.
    pub(crate) fn new() -> Result<Self, VcpuThreadError> {
        let thread = IdleThread::start("vcpu0", || {});
        let thread = thread.map_err(|source| VcpuThreadError::Start {
            vcpu_index: 0,
            source,
        })?;
        let confinement = Confinement::new(ThreadKind::Vcpu)?;
        Ok(Self {
            thread,
            confinement,
        })
    }
}

/// The vCPUs of a VM whose threads may not be ready yet. A drop ends the threads.
#[must_use = "the vCPUs cannot be used before `wait` or `into_paused`"]
pub(crate) struct StartingVcpus {
    /// The threads, by index.
    threads: Vec<StartingThread>,
}

impl StartingVcpus {
    /// Creates the vCPUs without starting their threads. The first vCPU uses the prepared thread,
    /// if there is one. `kind` is the kind of the threads. See [`PausedVcpus::start`].
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of open files.
    pub(crate) fn new(
        prepared: Option<PreparedVcpuThread>,
        kind: ThreadKind,
        vcpus: Vec<Box<dyn Vcpu>>,
        devices: &Arc<Devices>,
        listener: impl Fn(VcpuEvent) + Send + Sync + 'static,
    ) -> Result<Self, VcpuThreadError> {
        let listener: EventListener = Arc::new(listener);
        let (mut idle, confinement) = match prepared {
            Some(prepared) if kind == ThreadKind::Vcpu => {
                (Some(prepared.thread), prepared.confinement)
            }
            prepared => {
                let thread = prepared.map(|prepared| prepared.thread);
                (thread, Confinement::new(kind)?)
            }
        };
        let confinement = Arc::new(confinement);
        let threads = vcpus.into_iter().enumerate().map(|(vcpu_index, vcpu)| {
            let (devices, listener) = (Arc::clone(devices), Arc::clone(&listener));
            StartingThread::new(
                idle.take(),
                vcpu_index,
                vcpu,
                devices,
                listener,
                Arc::clone(&confinement),
            )
        });
        Ok(Self {
            threads: threads.collect(),
        })
    }

    /// Starts all threads without waiting for them.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(crate) fn start(mut self) -> Result<Self, VcpuThreadError> {
        self.threads
            .iter_mut()
            .try_for_each(StartingThread::start)?;
        Ok(self)
    }

    /// Waits until all threads are ready.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot confine them.
    pub(crate) fn wait(self) -> Result<PausedVcpus, VcpuThreadError> {
        let threads = self.threads.into_iter();
        let threads = threads.map(StartingThread::wait_until_ready);
        Ok(PausedVcpus {
            threads: threads.collect::<Result<_, _>>()?,
        })
    }

    /// Returns the vCPUs without starting their threads or waiting for them.
    /// [`PausedVcpus::resume`] does both.
    pub(crate) fn into_paused(self) -> PausedVcpus {
        let threads = self.threads.into_iter();
        PausedVcpus {
            threads: threads.map(StartingThread::into_thread).collect(),
        }
    }

    /// Restores the state of each vCPU, by index, as soon as its thread is ready. The vCPUs use the
    /// clock of the VM.
    ///
    /// # Errors
    ///
    /// Fails if a thread has ended.
    pub(crate) fn restore(self, states: Vec<VcpuState>) -> Result<RestoringVcpus, VcpuThreadError> {
        for (thread, state) in self.threads.iter().zip(states) {
            thread.request_restore(state)?;
        }
        Ok(RestoringVcpus(self))
    }
}

/// The vCPUs of a VM during the restore of their states.
#[must_use = "the restore of a state can fail"]
pub(crate) struct RestoringVcpus(StartingVcpus);

impl RestoringVcpus {
    /// Waits until all states are restored.
    ///
    /// # Errors
    ///
    /// Fails if a state cannot be restored, or if the host cannot confine a thread.
    pub(crate) fn wait(self) -> Result<PausedVcpus, VcpuThreadError> {
        let vcpus = self.0.wait()?;
        for thread in &vcpus.threads {
            thread.wait_until_restored()?;
        }
        Ok(vcpus)
    }
}

/// The vCPUs of a VM while none of them is running. Some of their threads may not be started yet.
#[derive(Debug)]
pub struct PausedVcpus {
    /// The threads, by index.
    threads: Vec<VcpuThread>,
}

impl PausedVcpus {
    /// Returns the activity of each vCPU, by index.
    pub(crate) fn activity(&self) -> Vec<VcpuActivity> {
        self.threads.iter().map(VcpuThread::activity).collect()
    }

    /// Starts a thread for each vCPU, which waits for the resumption. `listener` is called in these
    /// threads, and must not wait for them. The confinement of the threads also applies to
    /// `listener`.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create or confine a thread.
    pub fn start(
        vcpus: Vec<Box<dyn Vcpu>>,
        devices: &Arc<Devices>,
        listener: impl Fn(VcpuEvent) + Send + Sync + 'static,
    ) -> Result<Self, VcpuThreadError> {
        StartingVcpus::new(None, ThreadKind::Vcpu, vcpus, devices, listener)?
            .start()?
            .wait()
    }

    /// Starts the remaining threads without waiting for them.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(crate) fn start_threads(&mut self) -> Result<(), VcpuThreadError> {
        self.threads.iter_mut().try_for_each(VcpuThread::start)
    }

    /// Waits until the threads have started, and make no more system calls for their vCPUs. KVM on
    /// aarch64 refuses accesses to the state of the interrupt controller during such a call. For
    /// vCPUs that have already run, this method returns immediately.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(crate) fn wait_until_started(&mut self) -> Result<(), VcpuThreadError> {
        self.start_threads()?;
        self.threads
            .iter_mut()
            .try_for_each(VcpuThread::wait_until_started)
    }

    /// Restores the state of all vCPUs at the start of their threads, and then prepares the first
    /// one. The threads work in parallel.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses a state. All threads have ended in this case.
    pub fn reset(
        mut self,
        prepare_first: impl FnOnce(&dyn Vcpu) -> Result<(), HypervisorError> + Send + 'static,
    ) -> Result<Self, VcpuThreadError> {
        self.start_threads()?;
        let mut preparation: Option<Preparation> = Some(Box::new(prepare_first));
        for thread in &self.threads {
            thread.request_reset(preparation.take())?;
        }
        for thread in &self.threads {
            thread.wait_until_reset()?;
        }
        Ok(self)
    }

    /// Returns the number of vCPUs.
    pub(crate) fn count(&self) -> usize {
        self.threads.len()
    }

    /// Calls a function with a vCPU in its thread, and returns the result. The thread must have
    /// started ([`Self::wait_until_started`]).
    ///
    /// # Errors
    ///
    /// Fails if there is no such vCPU, or if its thread has ended.
    pub(crate) fn visit<T: Send + 'static>(
        &self,
        vcpu_index: usize,
        visit: impl FnOnce(&dyn Vcpu) -> T + Send + 'static,
    ) -> Result<T, VcpuThreadError> {
        let thread = self.threads.get(vcpu_index);
        let thread = thread.ok_or(VcpuThreadError::Unresponsive { vcpu_index })?;
        thread.visit(visit)
    }

    /// Returns the states and the clocks of all vCPUs, by index, at this time.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot read a state.
    pub fn states(
        &self,
        at: ClockReading,
    ) -> Result<(Vec<VcpuState>, Vec<VcpuClock>), VcpuThreadError> {
        // The threads read their states in parallel.
        let states = self.threads.iter().map(|thread| thread.request_state(at));
        let states = states.collect::<Result<Vec<_>, _>>()?;
        let threads = self.threads.iter().zip(states);
        threads
            .map(|(thread, state)| thread.wait_for_state(&state))
            .collect()
    }

    /// Sets the clocks of the vCPUs, by index, to values that they had at this time.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses a clock. All threads have ended in this case.
    pub fn set_clocks(
        self,
        clocks: Vec<VcpuClock>,
        at: ClockReading,
    ) -> Result<Self, VcpuThreadError> {
        for (thread, clock) in self.threads.iter().zip(clocks) {
            thread.request_clock_change(clock, at)?;
        }
        for thread in &self.threads {
            thread.wait_until_restored()?;
        }
        Ok(self)
    }

    /// Withholds the vCPUs with an unavailable index from the guest, and makes the others
    /// available. The caller must do this before the resumption.
    ///
    /// # Errors
    ///
    /// Fails if a thread cannot be started or confined, or if the host refuses the change.
    pub fn withhold_except(
        &mut self,
        is_available: impl Fn(usize) -> bool,
    ) -> Result<(), VcpuThreadError> {
        self.start_threads()?;
        withhold_except(&mut self.threads, is_available)
    }

    /// Resumes all vCPUs.
    ///
    /// # Errors
    ///
    /// Fails if a thread that was still starting cannot be confined, or if a thread has ended,
    /// which is a bug in Kiln.
    pub fn resume(self) -> Result<RunningVcpus, VcpuThreadError> {
        self.resume_only(|_| true)
    }

    /// Like [`Self::resume`], but resumes only the vCPUs with a usable index. The threads of the
    /// others are ready.
    ///
    /// # Errors
    ///
    /// See [`Self::resume`].
    pub fn resume_only(
        mut self,
        is_usable: impl Fn(usize) -> bool,
    ) -> Result<RunningVcpus, VcpuThreadError> {
        // All threads are started before the first wait, so they start in parallel.
        self.start_threads()?;
        let mut threads = self.threads.iter_mut();
        threads.try_for_each(VcpuThread::wait_until_ready)?;
        // The first vCPU can start the others, whose threads must have read their initial state by
        // then. Otherwise, they would start again at each reboot, in the middle of the new guest.
        let mut others = self.threads.iter_mut().skip(1);
        others.try_for_each(VcpuThread::wait_until_started)?;
        let mut vcpus = RunningVcpus {
            threads: self.threads,
            pause_begun: None,
        };
        vcpus.run_only(is_usable)?;
        Ok(vcpus)
    }
}

/// The vCPUs of a VM while they are running, except those that the guest may not use.
#[derive(Debug)]
pub struct RunningVcpus {
    /// The threads, by index.
    threads: Vec<VcpuThread>,
    /// The time of the first [`Self::begin_pause`].
    pause_begun: Option<Instant>,
}

impl RunningVcpus {
    /// Returns the activity of each vCPU, by index.
    pub(crate) fn activity(&self) -> Vec<VcpuActivity> {
        self.threads.iter().map(VcpuThread::activity).collect()
    }

    /// Ends all threads, which then no longer respond.
    #[cfg(test)]
    pub(crate) fn end_threads(&mut self) {
        self.threads.iter_mut().for_each(VcpuThread::end);
    }

    /// Resumes the vCPUs with a usable index, and pauses the others.
    ///
    /// # Errors
    ///
    /// Fails if a thread does not respond within five seconds. The caller must then drop the vCPUs.
    pub fn run_only(&mut self, is_usable: impl Fn(usize) -> bool) -> Result<(), VcpuThreadError> {
        let deadline = Instant::now() + PAUSE_TIMEOUT;
        for (index, thread) in self.threads.iter_mut().enumerate() {
            match (thread.is_resumed(), is_usable(index)) {
                (false, true) => thread.resume()?,
                (true, false) => {
                    thread.request_pause()?;
                    thread.wait_until_paused(deadline, || {})?;
                }
                (true, true) | (false, false) => {}
            }
        }
        Ok(())
    }

    /// Withholds the vCPUs with an unavailable index from the guest, and makes the others
    /// available. Skips the vCPUs that are running, so the caller must pause the unavailable ones
    /// first.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the change. The caller must then drop the vCPUs.
    pub fn withhold_except(
        &mut self,
        is_available: impl Fn(usize) -> bool,
    ) -> Result<(), VcpuThreadError> {
        withhold_except(&mut self.threads, is_available)
    }

    /// Pauses all vCPUs, and waits until none is running. Each vCPU first completes its current
    /// device access.
    ///
    /// # Errors
    ///
    /// Fails if a thread does not respond within five seconds. All threads end in this case, but
    /// the unresponsive one ends only when the host kernel permits it.
    pub fn pause(self) -> Result<PausedVcpus, VcpuThreadError> {
        self.pause_with_delay_callback(PAUSE_TIMEOUT, || {})
    }

    /// Like [`Self::pause`] with another time limit, but calls `on_delay` repeatedly if a vCPU
    /// exceeds the expected time. All vCPUs have been interrupted by then, so none executes guest
    /// code. An unresponsive thread is blocked in the host kernel, possibly by something that
    /// `on_delay` can remove.
    pub(crate) fn pause_with_delay_callback(
        mut self,
        limit: Duration,
        mut on_delay: impl FnMut(),
    ) -> Result<PausedVcpus, VcpuThreadError> {
        // All vCPUs are interrupted before the first wait, so they pause in parallel.
        self.threads
            .iter_mut()
            .try_for_each(VcpuThread::request_pause)?;
        let deadline = Instant::now() + limit;
        let threads = self.threads.iter_mut();
        let pauses = threads.map(|thread| thread.wait_until_paused(deadline, &mut on_delay));
        // An error does not end the loop: the drop of a thread that may still respond joins it, and
        // would wait without a limit.
        pauses.fold(Ok(()), Result::and)?;
        Ok(PausedVcpus {
            threads: self.threads,
        })
    }
}

/// Withholds the vCPUs with an unavailable index from the guest, and makes the others available.
/// Skips the vCPUs that are running, whose threads process no such request.
fn withhold_except(
    threads: &mut [VcpuThread],
    is_available: impl Fn(usize) -> bool,
) -> Result<(), VcpuThreadError> {
    let mut changing = Vec::new();
    for (index, thread) in threads.iter_mut().enumerate() {
        let availability = if is_available(index) {
            VcpuAvailability::Available
        } else {
            VcpuAvailability::Withheld
        };
        if !thread.is_resumed() && thread.request_availability(availability)? {
            changing.push(&*thread);
        }
    }
    // The threads work in parallel.
    changing
        .into_iter()
        .try_for_each(VcpuThread::wait_for_availability)
}
