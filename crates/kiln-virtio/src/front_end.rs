//! The front end of a device, which the driver initialises, uses and resets.
//!
//! The device owns the queues from the moment the driver is ready until a reset or a pause.
//! Returning them can take as long as the slowest request in flight, so no vCPU waits until the
//! end. After a reset, the status register keeps its value until the device has returned the
//! queues. The specification requires drivers to wait for the status to become zero.
//!
//! If the host lacks a resource for a session, the front end keeps the queues, and the session
//! [starts later](FrontEnd::start_waiting). The same applies after a cancelled pause if the device
//! has not returned all queues yet.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use kiln_event::Event;
use kiln_interrupts::InterruptSignal;
use kiln_memory::GuestMemory;
use kiln_pci::Msix;
use serde::{Deserialize, Serialize};

use crate::device::features;
use crate::driver_signal::DriverSignalState;
use crate::waiting_devices::is_shortage;
use crate::{
    ActiveQueue, Device, DriverSignal, Queue, QueueError, QueueState, ReturningQueues, Session,
    SessionOrigin, WaitingDevices,
};

mod registers;

pub(crate) use registers::COMMON_REGISTERS_SIZE;
use registers::{DeviceStatus, DriverRegisters, NO_VECTOR};

/// Offset of the device status in the common registers.
const STATUS: usize = 20;

/// Maximum time that a read of the device status waits for the end of a reset. Without requests in
/// flight, a device returns its queues as soon as its thread runs. Linux sleeps for one or two
/// timer ticks, up to 20 ms, if the first read shows an incomplete reset.
const RESET_WAIT: Duration = Duration::from_millis(1);

/// Maximum time that a cancelled pause waits for queues without requests in flight. They arrive as
/// soon as the workers run, usually within microseconds. The caller serves the API, and can have
/// many devices. After this time, the device waits for the next attempt to start it.
const CANCELLATION_WAIT: Duration = Duration::from_millis(50);

/// State of a paused front end.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FrontEndState {
    /// Registers written by the driver.
    registers: DriverRegisters,
    /// Notifications sent to the driver, and those still to be sent.
    signal: DriverSignalState,
}

impl FrontEndState {
    /// Returns the state after a reset.
    pub(crate) fn new(device: &dyn Device) -> Self {
        Self {
            registers: DriverRegisters::new(device.queue_sizes()),
            signal: DriverSignalState::default(),
        }
    }

    /// Returns the features that the driver selected.
    pub(crate) fn features(&self) -> u64 {
        self.registers.features
    }

    /// Returns the feature bits that the device has accepted, but that this device does not offer.
    pub(crate) fn missing_features(&self, device: &dyn Device) -> u64 {
        if self
            .registers
            .status
            .contains(DeviceStatus::FEATURES_ACCEPTED)
        {
            self.registers.features & !offered_features(device)
        } else {
            0
        }
    }

    /// Returns whether this can be the state of `device`. The state is untrusted.
    pub(crate) fn fits(&self, device: &dyn Device) -> bool {
        let queues = &self.registers.queues;
        let sizes = device.queue_sizes();
        // A driver can write any feature bits until the device has accepted them.
        let status = self.registers.status;
        let can_agree = status.contains(DeviceStatus::FEATURES_ACCEPTED)
            || !status.contains(DeviceStatus::DRIVER_READY);
        let is_smaller = |(queue, size): (&registers::QueueSetup, &u16)| queue.layout.size <= *size;
        can_agree
            && self.missing_features(device) == 0
            && queues.len() == sizes.len()
            && queues.iter().zip(sizes).all(is_smaller)
    }
}

/// The owner of the queues.
#[derive(Debug)]
enum Phase {
    /// No owner: the driver is not ready, or the device needs a reset.
    Idle,
    /// No owner, because the host lacked a resource for the session of this origin. The next
    /// attempt starts it. For the driver, the device is slow.
    Waiting(SessionOrigin),
    /// The device.
    Running,
    /// The device, until it returns them. The reset is then complete.
    Resetting(ReturningQueues),
    /// The device, until it returns them. The device is then paused.
    Pausing(ReturningQueues),
    /// The device, until it returns them. The pause was cancelled, so the next attempt after that
    /// starts a new session. For the driver, the device is slow.
    Returning(ReturningQueues),
    /// No owner, but the driver is ready.
    Paused,
}

/// The front end of a device.
#[derive(Debug)]
pub(crate) struct FrontEnd {
    /// Guest memory.
    memory: GuestMemory,
    /// The back end.
    device: Arc<dyn Device>,
    /// MSI-X vectors.
    msix: Arc<Msix>,
    /// Reports configuration changes and errors to the driver.
    signal: Arc<DriverSignal>,
    /// Notification event of each queue.
    notifications: Vec<Arc<Event>>,
    /// Registers written by the driver.
    registers: DriverRegisters,
    /// The owner of the queues.
    phase: Phase,
    /// Receives a report if the device waits for a resource of the host, or for its queues.
    waiting: Arc<WaitingDevices>,
}

impl FrontEnd {
    /// Returns the front end of a device in this state. The device is paused.
    pub(crate) fn new(
        memory: GuestMemory,
        device: Arc<dyn Device>,
        msix: Arc<Msix>,
        waiting: Arc<WaitingDevices>,
        state: &FrontEndState,
    ) -> io::Result<Self> {
        let queues = state.registers.queues.iter();
        let notifications = queues.map(|_| Event::new().map(Arc::new));
        let mut front_end = Self {
            memory,
            device,
            msix,
            signal: Arc::new(DriverSignal::new(state.signal)),
            notifications: notifications.collect::<Result<_, _>>()?,
            registers: state.registers.clone(),
            phase: Phase::Idle,
            waiting,
        };
        front_end.phase = front_end.phase_without_queues();
        Ok(front_end)
    }

    /// Returns the back end.
    pub(crate) fn device(&self) -> &dyn Device {
        &*self.device
    }

    /// Returns the back end after it has discarded all state of the driver. The device must be
    /// paused.
    pub(crate) fn unused_device(&mut self) -> Arc<dyn Device> {
        self.reset();
        Arc::clone(&self.device)
    }

    /// Returns the signal that reports changes to the driver.
    pub(crate) fn signal(&self) -> &Arc<DriverSignal> {
        &self.signal
    }

    /// Returns the notification events of the queues that the device currently serves, or will
    /// without an action of the driver. The events keep the notifications.
    pub(crate) fn served_queues(&self) -> impl Iterator<Item = (usize, &Event)> {
        let is_running = matches!(
            self.phase,
            Phase::Running | Phase::Waiting(_) | Phase::Returning(_)
        );
        let queues = self.registers.queues.iter().zip(&self.notifications);
        queues
            .enumerate()
            .filter(move |(_, (setup, _))| is_running && setup.is_enabled)
            .map(|(index, (_, event))| (index, &**event))
    }

    /// Reads from the common registers.
    pub(crate) fn read(&mut self, offset: usize, data: &mut [u8]) {
        self.finish_reset_within(RESET_WAIT);
        let features = offered_features(&*self.device);
        let signal = self.signal.state();
        self.registers.read(offset, data, features, signal);
    }

    /// Writes to the common registers.
    pub(crate) fn write(&mut self, offset: usize, data: &[u8]) {
        self.finish_reset_within(Duration::ZERO);
        match (offset, data) {
            (STATUS, [0]) => self.reset(),
            (STATUS, [status]) => self.set_status(DeviceStatus(*status)),
            // A ready driver has completed the initialisation, and must reset the device to change
            // anything. The select registers have no effect on the device.
            (0 | 8 | 22, _) => self.write_register(offset, data),
            _ if matches!(self.phase, Phase::Idle) => self.write_register(offset, data),
            _ => {}
        }
    }

    /// Writes to any common register except the status.
    fn write_register(&mut self, offset: usize, data: &[u8]) {
        let sizes = self.device.queue_sizes();
        self.registers.write(offset, data, sizes);
    }

    /// Applies a write of the driver to the device status.
    fn set_status(&mut self, status: DeviceStatus) {
        let current = self.registers.status;
        // Only a reset clears status bits, and writes during a reset are ignored.
        if !status.contains(current) || matches!(self.phase, Phase::Resetting(_)) {
            return;
        }
        let is_new = |bit| status.contains(bit) && !current.contains(bit);
        let mut accepted = status.of_driver();
        if is_new(DeviceStatus::FEATURES_ACCEPTED) && !self.accepts_features() {
            // The driver reads the status back and finds the bit cleared.
            accepted = accepted.without(DeviceStatus::FEATURES_ACCEPTED);
        }
        if !accepted.contains(DeviceStatus::FEATURES_ACCEPTED) {
            accepted = accepted.without(DeviceStatus::DRIVER_READY);
        }
        self.registers.status = accepted;
        if is_new(DeviceStatus::DRIVER_READY) && accepted.contains(DeviceStatus::DRIVER_READY) {
            self.start(SessionOrigin::NewDriver);
        }
    }

    /// Returns whether the device supports the features that the driver selected.
    fn accepts_features(&self) -> bool {
        let chosen = self.registers.features;
        chosen & !offered_features(&*self.device) == 0 && chosen & features::VERSION_1 != 0
    }

    /// Hands the queues to the device.
    fn start(&mut self, origin: SessionOrigin) {
        let vector = self.registers.configuration_vector;
        self.signal.connect(self.interrupt(vector));
        let queues = match self.active_queues() {
            Ok(queues) => queues,
            Err(error) => {
                log::warn!("cannot start the {:?} device: {error}", self.device.kind());
                self.give_up();
                return;
            }
        };
        let was_waiting = matches!(self.phase, Phase::Waiting(_));
        if origin == SessionOrigin::Resumed && !was_waiting {
            interrupt_once(&queues);
        }
        let started = self.device.start(Session {
            origin,
            features: self.registers.features,
            queues,
            signal: Arc::clone(&self.signal),
        });
        let kind = self.device.kind();
        match started {
            Ok(()) => {
                if was_waiting {
                    log::info!("the {kind} device of the guest works again");
                }
                self.phase = Phase::Running;
            }
            Err(error) if is_shortage(&error) => {
                if !was_waiting {
                    log::error!(
                        "the {kind} device of the guest waits, because the host has no resources \
                         for it: {error}"
                    );
                }
                self.phase = Phase::Waiting(origin);
                self.waiting.add();
            }
            Err(error) => {
                log::error!("cannot start the {kind} device of the guest: {error}");
                self.give_up();
            }
        }
    }

    /// Makes the driver reset the device, which cannot serve it.
    fn give_up(&mut self) {
        self.phase = Phase::Idle;
        self.signal.report_broken();
    }

    /// Starts the session again that could not start or continue before, if there is one.
    pub(crate) fn start_waiting(&mut self) {
        match self.phase {
            Phase::Waiting(origin) => self.start(origin),
            Phase::Returning(_) => self.resume_within(Duration::ZERO),
            _ => {}
        }
    }

    /// Returns the queues that the driver enabled.
    fn active_queues(&self) -> Result<Vec<ActiveQueue>, QueueError> {
        let uses_event_index = self.registers.features & features::EVENT_INDEX != 0;
        let queues = self.registers.queues.iter().zip(&self.notifications);
        let enabled = queues
            .enumerate()
            .filter(|(_, (setup, _))| setup.is_enabled);
        enabled
            .map(|(index, (setup, notifications))| {
                let state = QueueState {
                    layout: setup.layout,
                    uses_event_index,
                    position: setup.position,
                };
                Ok(ActiveQueue {
                    index,
                    queue: Queue::new(self.memory.clone(), &state)?,
                    notifications: Arc::clone(notifications),
                    interrupt: self.interrupt(setup.vector),
                })
            })
            .collect()
    }

    /// Returns the signal of a vector, if the vector exists.
    fn interrupt(&self, vector: u16) -> Option<InterruptSignal> {
        if vector == NO_VECTOR {
            return None;
        }
        self.msix.signal(vector.into())
    }

    /// Starts a reset, and completes it if the device returns the queues immediately.
    fn reset(&mut self) {
        self.device.abandon_requests();
        self.phase = match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Idle | Phase::Paused | Phase::Waiting(_) => {
                self.finish_reset();
                return;
            }
            Phase::Running => Phase::Resetting(self.device.stop()),
            Phase::Pausing(queues) | Phase::Returning(queues) | Phase::Resetting(queues) => {
                Phase::Resetting(queues)
            }
        };
        self.finish_reset_within(Duration::ZERO);
    }

    /// Completes a pending reset if the device returns the queues within `timeout`.
    fn finish_reset_within(&mut self, timeout: Duration) {
        if let Phase::Resetting(queues) = &mut self.phase
            && queues.wait(timeout).is_some()
        {
            self.finish_reset();
        }
    }

    /// Discards all state of the driver.
    fn finish_reset(&mut self) {
        self.device.forget_driver();
        self.registers = DriverRegisters::new(self.device.queue_sizes());
        self.signal.reset();
        self.phase = Phase::Idle;
    }

    /// Requests the queues from the device, if the device has them.
    pub(crate) fn begin_pause(&mut self) {
        self.phase = match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Running => Phase::Pausing(self.device.stop()),
            Phase::Returning(queues) => Phase::Pausing(queues),
            // The registers contain the positions of the queues.
            Phase::Waiting(_) => Phase::Paused,
            phase => phase,
        };
    }

    /// Waits up to `timeout` for the device to return the queues, and returns whether it did. A
    /// pending reset is then complete.
    pub(crate) fn finish_pause(&mut self, timeout: Duration) -> bool {
        match &mut self.phase {
            Phase::Idle | Phase::Paused => {}
            Phase::Running | Phase::Waiting(_) => return false,
            Phase::Resetting(queues) => {
                if queues.wait(timeout).is_none() {
                    return false;
                }
                self.finish_reset();
            }
            Phase::Pausing(queues) | Phase::Returning(queues) => {
                let Some(queues) = queues.wait(timeout) else {
                    return false;
                };
                self.take_back(&queues);
                self.phase = self.phase_without_queues();
            }
        }
        self.signal.disconnect();
        true
    }

    /// Returns whether the device is paused, and serves the same queues after a resume.
    pub(crate) fn is_resumable(&self) -> bool {
        matches!(self.phase, Phase::Paused)
    }

    /// Continues the session, even if the device has not returned the queues yet.
    pub(crate) fn cancel_pause(&mut self) {
        self.phase = match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Pausing(queues) => match self.device.cancel_stop(queues) {
                Ok(()) => Phase::Running,
                Err(queues) => Phase::Returning(queues),
            },
            phase => phase,
        };
        // The device may have completed its requests in the meantime. It then returns its queues as
        // soon as its workers run. Slow storage does not delay this: a worker that it can block
        // serves only one disk, whose requests are complete here. A worker of several devices can
        // wait for guest memory that is missing after a restore, up to the time limit of the memory
        // server. A pending reset continues.
        //
        // The call includes a device that had no session before the pause, because the host had no
        // resources for it.
        self.resume_within(CANCELLATION_WAIT);
    }

    /// Resumes the session if the device returns the queues within `timeout`. Otherwise, the next
    /// attempt to start waiting devices does so.
    fn resume_within(&mut self, timeout: Duration) {
        if matches!(self.phase, Phase::Returning(_)) && !self.finish_pause(timeout) {
            self.waiting.add();
        }
        self.resume();
    }

    /// Saves the position of each queue. If the device does not return a queue at rest, the set of
    /// completed requests is unknown, and the device needs a reset.
    fn take_back(&mut self, queues: &[ActiveQueue]) {
        for (index, setup) in self.registers.queues.iter_mut().enumerate() {
            let returned = queues.iter().find(|queue| queue.index == index);
            match returned.and_then(|returned| returned.queue.state()) {
                Some(state) => setup.position = state.position,
                None if setup.is_enabled => self.signal.report_broken(),
                None => {}
            }
        }
    }

    /// Returns the phase that corresponds to the registers while the device has no queues.
    fn phase_without_queues(&self) -> Phase {
        let is_ready = self.registers.status.contains(DeviceStatus::DRIVER_READY);
        if is_ready && !self.signal.is_broken() {
            Phase::Paused
        } else {
            Phase::Idle
        }
    }

    /// Resumes the session after a pause.
    pub(crate) fn resume(&mut self) {
        if matches!(self.phase, Phase::Paused) {
            self.start(SessionOrigin::Resumed);
        }
    }

    /// Returns the state, which is complete only while the device has no queues.
    pub(crate) fn state(&self) -> FrontEndState {
        FrontEndState {
            registers: self.registers.clone(),
            signal: self.signal.state(),
        }
    }
}

/// Sends one interrupt for each queue. An interrupt in flight at the time of the snapshot would
/// otherwise be lost. A driver ignores a spurious interrupt.
fn interrupt_once(queues: &[ActiveQueue]) {
    for interrupt in queues.iter().filter_map(|queue| queue.interrupt.as_ref()) {
        interrupt.raise();
    }
}

/// Returns all features that a device offers.
fn offered_features(device: &dyn Device) -> u64 {
    device.features() | device.queue_features()
}
