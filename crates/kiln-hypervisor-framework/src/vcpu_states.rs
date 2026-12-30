//! The states of all vCPUs of a VM: whether they run, and who wants to stop them.
//!
//! On KVM, this is part of the kernel. The threads of the vCPUs share this structure, because a
//! vCPU starts others through the firmware (PSCI), and because any thread can interrupt a vCPU. A
//! vCPU locks it only when it starts or stops, and not for each access of a device.

use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kiln_hypervisor::{HypervisorError, VcpuInterrupter, vcpu_affinity};

use crate::framework::VcpuHandle;

/// The start of a vCPU by another one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Start {
    /// The address of the first instruction.
    pub(crate) entry: u64,
    /// The value of X0.
    pub(crate) argument: u64,
}

/// Whether a vCPU runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Power {
    /// The vCPU waits for a start by another vCPU.
    Off,
    /// Another vCPU has requested the start, and the thread of the vCPU has not begun yet.
    Starting(Start),
    /// The vCPU runs.
    On,
    /// The guest cannot use the vCPU.
    Withheld,
}

/// The time limit for the creation of the vCPUs with lower indices, which takes milliseconds.
const CREATION_TIMEOUT: Duration = Duration::from_secs(10);

/// The reason why the guest cannot start a vCPU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StartError {
    /// No vCPU has this affinity.
    Unknown,
    /// The vCPU runs already, or is withheld from the guest.
    AlreadyOn,
    /// Another start is in progress.
    InProgress,
}

/// The result of [`VcpuStates::wait`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Wait {
    /// The vCPU continues with its registers.
    Continue,
    /// The vCPU starts with new registers.
    Start(Start),
    /// Another thread has stopped the vCPU.
    Stopped,
}

/// The request of another thread to stop a vCPU.
///
/// The framework stops a vCPU with an exit of its own, but any other exit takes precedence. A guest
/// whose instructions all cause exits would therefore run forever. The vCPU also reads this value
/// after each exit.
#[derive(Debug, Default)]
pub(crate) struct StopRequest(AtomicBool);

impl StopRequest {
    /// Returns whether another thread has made the request, and removes it.
    ///
    /// The framework can still cause its own exit later. No request exists for such an exit.
    pub(crate) fn take(&self) -> bool {
        // The first read avoids a write for each exit.
        self.0.load(Ordering::Acquire) && self.0.swap(false, Ordering::AcqRel)
    }
}

/// The state of one vCPU.
#[derive(Debug)]
struct State {
    /// Whether the vCPU runs.
    power: Power,
    /// Whether another thread wants to stop the vCPU.
    stop_request: Arc<StopRequest>,
    /// The vCPU in the framework, once its thread has created it.
    handle: Option<VcpuHandle>,
}

/// The states of all vCPUs of a VM.
#[derive(Debug, Default)]
pub(crate) struct VcpuStates {
    /// The states by index.
    states: Mutex<BTreeMap<u32, State>>,
    /// Notified after each change for which a thread can wait.
    changed: Condvar,
}

impl VcpuStates {
    /// Adds a vCPU that runs, and returns the requests to stop it.
    ///
    /// # Errors
    ///
    /// Fails if a vCPU with this index exists.
    pub(crate) fn add(&self, index: u32) -> Result<Arc<StopRequest>, HypervisorError> {
        let mut states = self.lock();
        if states.contains_key(&index) {
            return Err(HypervisorError::Refused {
                action: "create a vCPU",
                source: io::ErrorKind::AlreadyExists.into(),
            });
        }
        let stop_request = Arc::<StopRequest>::default();
        let state = State {
            power: Power::On,
            stop_request: Arc::clone(&stop_request),
            handle: None,
        };
        states.insert(index, state);
        Ok(stop_request)
    }

    /// Removes a vCPU. Its interrupter has no effect afterwards.
    pub(crate) fn remove(&self, index: u32) {
        self.lock().remove(&index);
        self.changed.notify_all();
    }

    /// Waits until the framework has all vCPUs with lower indices.
    ///
    /// The framework numbers the vCPUs in the order of their creation, and its state of the
    /// interrupt controller identifies them by this number. With another order after a restore, a
    /// vCPU would have the private interrupts of another one, and would lose its timer.
    ///
    /// # Errors
    ///
    /// Fails if a vCPU with a lower index has no thread within the time limit.
    pub(crate) fn wait_for_lower(&self, index: u32) -> Result<(), HypervisorError> {
        let is_missing = |states: &mut BTreeMap<u32, State>| {
            let mut lower = states.range(..index);
            lower.any(|(_, state)| state.handle.is_none())
        };
        let states = self.lock();
        let waited = self
            .changed
            .wait_timeout_while(states, CREATION_TIMEOUT, is_missing);
        let (_states, result) = waited.unwrap_or_else(PoisonError::into_inner);
        if result.timed_out() {
            return Err(HypervisorError::Refused {
                action: "create a vCPU before those with lower indices",
                source: io::ErrorKind::TimedOut.into(),
            });
        }
        Ok(())
    }

    /// Sets the vCPU of the framework.
    pub(crate) fn set_handle(&self, index: u32, handle: VcpuHandle) {
        if let Some(state) = self.lock().get_mut(&index) {
            state.handle = Some(handle);
        }
        self.changed.notify_all();
    }

    /// Changes whether a vCPU runs.
    pub(crate) fn set_power(&self, index: u32, power: Power) {
        if let Some(state) = self.lock().get_mut(&index) {
            state.power = power;
        }
        self.changed.notify_all();
    }

    /// Returns whether the vCPU with this affinity runs, or `None` if there is none.
    pub(crate) fn power(&self, affinity: u64) -> Option<Power> {
        let states = self.lock();
        let mut found = states.iter();
        let (_, state) = found.find(|(index, _)| has_affinity(**index, affinity))?;
        Some(state.power)
    }

    /// Starts the vCPU with this affinity.
    pub(crate) fn start(&self, affinity: u64, start: Start) -> Result<(), StartError> {
        let mut states = self.lock();
        let mut found = states.iter_mut();
        let found = found.find(|(index, _)| has_affinity(**index, affinity));
        let (_, state) = found.ok_or(StartError::Unknown)?;
        match state.power {
            Power::Off => state.power = Power::Starting(start),
            Power::Starting(_) => return Err(StartError::InProgress),
            Power::On | Power::Withheld => return Err(StartError::AlreadyOn),
        }
        drop(states);
        self.changed.notify_all();
        Ok(())
    }

    /// Waits until the vCPU can run, or until another thread stops it.
    pub(crate) fn wait(&self, index: u32) -> Wait {
        let mut states = self.lock();
        loop {
            let Some(state) = states.get_mut(&index) else {
                return Wait::Stopped;
            };
            if state.stop_request.take() {
                return Wait::Stopped;
            }
            match state.power {
                Power::On => return Wait::Continue,
                Power::Starting(start) => {
                    state.power = Power::On;
                    return Wait::Start(start);
                }
                Power::Off | Power::Withheld => {}
            }
            let guard = self.changed.wait(states);
            states = guard.unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Requests the stop of a vCPU. The lock prevents that [`Self::wait`] misses the request.
    fn request_stop(&self, index: u32) -> Result<(), HypervisorError> {
        let mut states = self.lock();
        let Some(state) = states.get_mut(&index) else {
            return Ok(());
        };
        state.stop_request.0.store(true, Ordering::Release);
        self.changed.notify_all();
        state.handle.map_or(Ok(()), VcpuHandle::stop)
    }

    /// Locks the states. They are consistent even after a panic of another thread, because each
    /// change is one step.
    fn lock(&self) -> MutexGuard<'_, BTreeMap<u32, State>> {
        self.states.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Returns whether the vCPU with this index has the affinity.
fn has_affinity(index: u32, affinity: u64) -> bool {
    u64::from(vcpu_affinity(index)) == affinity
}

/// Interrupts a vCPU.
#[derive(Debug)]
pub(crate) struct StateInterrupter {
    /// The states of all vCPUs. The interrupter does not keep the VM alive.
    states: Arc<VcpuStates>,
    /// The index of the vCPU.
    index: u32,
}

impl StateInterrupter {
    /// Creates the interrupter of the vCPU with this index.
    pub(crate) fn new(states: Arc<VcpuStates>, index: u32) -> Self {
        Self { states, index }
    }
}

impl VcpuInterrupter for StateInterrupter {
    fn interrupt(&self) -> Result<(), HypervisorError> {
        self.states.request_stop(self.index)
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    const START: Start = Start {
        entry: 0x1000,
        argument: 7,
    };

    #[test]
    fn a_vcpu_starts_only_once() {
        let states = VcpuStates::default();
        states.add(0).unwrap();
        states.add(17).unwrap();
        assert!(states.add(17).is_err());
        states.set_power(17, Power::Off);
        assert_eq!(states.start(0, START), Err(StartError::AlreadyOn));
        assert_eq!(states.start(17, START), Err(StartError::Unknown));
        assert_eq!(states.start(0x101, START), Ok(()));
        assert_eq!(states.start(0x101, START), Err(StartError::InProgress));
        assert_eq!(states.wait(17), Wait::Start(START));
        assert_eq!(states.start(0x101, START), Err(StartError::AlreadyOn));
        assert_eq!(states.wait(17), Wait::Continue);
    }

    #[test]
    fn a_withheld_vcpu_cannot_start() {
        let states = VcpuStates::default();
        states.add(1).unwrap();
        states.set_power(1, Power::Withheld);
        assert_eq!(states.start(1, START), Err(StartError::AlreadyOn));
        states.set_power(1, Power::Off);
        assert_eq!(states.start(1, START), Ok(()));
    }

    #[test]
    fn a_waiting_vcpu_can_be_started_and_stopped() {
        let states = Arc::new(VcpuStates::default());
        let stop_request = states.add(1).unwrap();
        states.set_power(1, Power::Off);
        let interrupter = StateInterrupter::new(Arc::clone(&states), 1);
        thread::scope(|scope| {
            let waiting = scope.spawn(|| states.wait(1));
            interrupter.interrupt().unwrap();
            assert_eq!(waiting.join().unwrap(), Wait::Stopped);
            let waiting = scope.spawn(|| states.wait(1));
            states.start(1, START).unwrap();
            assert_eq!(waiting.join().unwrap(), Wait::Start(START));
        });
        assert!(!stop_request.take());
        interrupter.interrupt().unwrap();
        assert!(stop_request.take());
        assert!(!stop_request.take());
        states.remove(1);
        interrupter.interrupt().unwrap();
        assert!(!stop_request.take());
    }
}
