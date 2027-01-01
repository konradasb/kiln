//! The virtio transport over PCI.
//!
//! Each queue has a doorbell, a register to which the driver writes to notify the device. The
//! hypervisor converts such a write to an event without an exit to the VMM. The doorbells follow
//! the BAR when the guest moves it. They remain registered during a pause, when no vCPU can write
//! to them, because the hypervisor takes about 0.1 ms to add or remove each doorbell.
//!
//! Every transport is constructed paused and from a state, for a new VM as well as for a restored
//! one. Every boot therefore exercises the restore path.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kiln_hypervisor::DoorbellController;
use kiln_interrupts::{InterruptError, InterruptRouter};
use kiln_memory::GuestMemory;
use kiln_pci::{
    BAR_COUNT, BarRanges, BarWidth, Configuration, Function, Identity, Msix, MsixState, Slot,
};
use kiln_units::HexBytes;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::front_end::FrontEnd;
use crate::{Device, DriverSignal, FrontEndState, WaitingDevices};

mod doorbells;
mod register_map;

use doorbells::Doorbells;
use register_map::{BAR_SIZE, Capabilities, MAX_QUEUES, Region, queue_of_doorbell};

/// PCI vendor ID of all virtio devices.
const VENDOR: u16 = 0x1af4;

/// PCI device ID of virtio device type 0.
const FIRST_DEVICE: u16 = 0x1040;

/// Resources that all transports of a VM share.
#[derive(Clone, Debug)]
pub struct TransportHost {
    /// Guest memory.
    pub memory: GuestMemory,
    /// Converts doorbell writes to events. Without it, each doorbell write stops the vCPU, and the
    /// transport signals the event of the queue.
    pub doorbells: Option<Arc<dyn DoorbellController>>,
    /// Routes the MSI-X interrupts.
    pub interrupts: Arc<InterruptRouter>,
    /// The size of the address in the BARs.
    pub bar_width: BarWidth,
    /// Receives a report if a device waits for a resource of the host.
    pub waiting: Arc<WaitingDevices>,
}

/// Number of bytes of the device-specific registers in the saved state. No device type of Kiln has
/// more registers.
const DEVICE_REGISTERS_SIZE: usize = 64;

/// Error of the construction of a transport.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum TransportError {
    /// The device has more queues than the BAR has doorbells.
    #[error("{count} queues exceed the maximum of {MAX_QUEUES} for a device")]
    TooManyQueues {
        /// Number of queues of the device.
        count: usize,
    },
    /// The configuration space is full.
    #[error("the configuration space of the device has no room for its capabilities")]
    TooManyCapabilities,
    /// The saved state belongs to another device.
    #[error("the saved state belongs to another device")]
    WrongState,
    /// The guest uses features that the device does not offer, for example because the host kernel
    /// is older than that of the previous host.
    #[error(
        "the guest uses features of a virtio device that this host does not offer: {features:#x}"
    )]
    MissingFeatures {
        /// The feature bits.
        features: u64,
    },
    /// The device-specific registers, such as the disk size, differ from those that the guest has
    /// read, and the driver does not read them again.
    #[error("the device differs from the one that the guest has initialised")]
    OtherRegisters,
    /// An interrupt could not be set up.
    #[error(transparent)]
    Interrupt(#[from] InterruptError),
    /// The limit of open files is reached.
    #[error("failed to create an event for a queue: {0}")]
    Event(#[source] io::Error),
}

/// Saved state of a virtio device on PCI.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PciTransportState {
    /// The configuration space.
    configuration: HexBytes,
    /// The MSI-X vectors.
    msix: MsixState,
    /// The common registers.
    front_end: FrontEndState,
    /// The device-specific registers. The device provides most of them itself. They are saved to
    /// detect a changed device, and to restore the values that the driver wrote.
    device_registers: HexBytes,
    /// The settings that the driver has made with commands. Only few devices have any.
    #[serde(default, skip_serializing_if = "HexBytes::is_empty")]
    commanded_settings: HexBytes,
}

impl PciTransportState {
    /// Returns the state of a device that no guest has used.
    #[must_use]
    pub fn new(device: &dyn Device) -> Self {
        Self {
            configuration: HexBytes::default(),
            msix: MsixState::new(vector_count(device)),
            front_end: FrontEndState::new(device),
            device_registers: device_registers(device),
            commanded_settings: HexBytes::default(),
        }
    }

    /// Returns whether the driver of this state can continue with the registers of `device`.
    fn has_registers_of(&self, device: &dyn Device) -> bool {
        if device.kind().has_machine_specific_registers() {
            return true;
        }
        let count = device.readable_registers(self.front_end.features());
        let current = device_registers(device);
        let [saved, current] = [&self.device_registers, &current].map(HexBytes::as_bytes);
        saved.len() == current.len() && saved.iter().take(count).eq(current.iter().take(count))
    }
}

/// Returns the number of vectors of a device: one for each queue, and one for configuration
/// changes.
fn vector_count(device: &dyn Device) -> usize {
    device.queue_sizes().len().saturating_add(1)
}

/// Returns the content of the device-specific registers.
fn device_registers(device: &dyn Device) -> HexBytes {
    let mut registers = [0; DEVICE_REGISTERS_SIZE];
    device.read_configuration(0, &mut registers);
    registers.as_slice().into()
}

/// A virtio device on PCI.
#[derive(Debug)]
pub struct PciTransport {
    /// State that the guest can change.
    inner: Mutex<Inner>,
    /// Reports configuration changes and errors to the driver.
    signal: Arc<DriverSignal>,
}

/// State that the guest can change.
#[derive(Debug)]
struct Inner {
    /// The configuration space.
    configuration: Configuration,
    /// Offsets of the writable capabilities in the configuration space.
    capabilities: Capabilities,
    /// The MSI-X vectors.
    msix: Arc<Msix>,
    /// The common registers and the device.
    front_end: FrontEnd,
    /// The registered doorbells.
    doorbells: Doorbells,
}

impl PciTransport {
    /// Returns the signal that reports changes of the device configuration to the driver.
    #[must_use]
    pub fn signal(&self) -> &Arc<DriverSignal> {
        &self.signal
    }

    /// Registers the doorbells of all active queues with the hypervisor. Before that, a doorbell
    /// write exits to the VMM and reaches the device through [`Function::write_bar`], so the guest
    /// can run before this method is called.
    pub fn place_doorbells(&self) {
        self.inner().place_doorbells();
    }

    /// Starts the device if the host lacked a resource for that before, or if the device returned
    /// its queues too late for a cancelled pause. The caller repeats the call at intervals while
    /// [`WaitingDevices::is_any`] returns true.
    pub fn start_waiting(&self) {
        self.inner().front_end.start_waiting();
    }

    /// Allows the device to drop requests that it cannot complete at present
    /// ([`Device::abandon_requests`]). The next user of the device must be a new transport.
    pub fn abandon_requests(&self) {
        self.inner().front_end.device().abandon_requests();
    }

    /// Requests the device to complete its requests in flight. Several devices can be requested to
    /// pause before the caller waits for the first.
    ///
    /// The vCPUs must be paused, and must remain paused until the transport is resumed.
    #[must_use = "the device stays paused"]
    pub fn pause(self: &Arc<Self>) -> PausingTransport {
        self.inner().front_end.begin_pause();
        PausingTransport(Arc::clone(self))
    }

    /// Locks the state that the guest can change. No thread panics while it holds the lock.
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A transport whose device completes its requests in flight.
#[derive(Debug)]
#[must_use = "the device stays paused"]
pub struct PausingTransport(Arc<PciTransport>);

impl PausingTransport {
    /// Waits up to `timeout` until no request is in flight.
    ///
    /// # Errors
    ///
    /// Returns the transport on a timeout, so that the caller can wait again. A request can take
    /// arbitrarily long if the storage does not respond.
    pub fn wait(self, timeout: Duration) -> Result<PausedTransport, Self> {
        let mut inner = self.0.inner();
        let is_paused = inner.front_end.finish_pause(timeout);
        if is_paused && !inner.front_end.is_resumable() {
            inner.place_doorbells();
        }
        drop(inner);
        if is_paused {
            Ok(PausedTransport(self.0))
        } else {
            Err(self)
        }
    }

    /// Cancels the pause, and continues the session whether or not the device has stopped.
    #[must_use]
    pub fn cancel(self) -> Arc<PciTransport> {
        let mut inner = self.0.inner();
        inner.front_end.cancel_pause();
        inner.place_doorbells();
        drop(inner);
        self.0
    }
}

/// A transport with an inactive device. Only a paused transport has a state.
#[derive(Debug)]
#[must_use = "the device stays paused"]
pub struct PausedTransport(Arc<PciTransport>);

impl PausedTransport {
    /// Attaches a device in this state to PCI. The slot determines the initial address of the BAR.
    ///
    /// # Errors
    ///
    /// Fails if the state does not belong to this device, or if the host is out of file descriptors
    /// or interrupt lines.
    pub fn new(
        host: &TransportHost,
        device: Arc<dyn Device>,
        slot: Slot,
        state: &PciTransportState,
    ) -> Result<Self, TransportError> {
        let count = device.queue_sizes().len();
        if count > MAX_QUEUES {
            return Err(TransportError::TooManyQueues { count });
        }
        let features = state.front_end.missing_features(&*device);
        if features != 0 {
            return Err(TransportError::MissingFeatures { features });
        }
        let has_same_vectors = state.msix.vector_count() == vector_count(&*device);
        if !has_same_vectors || !state.front_end.fits(&*device) {
            return Err(TransportError::WrongState);
        }
        if !state.has_registers_of(&*device) {
            return Err(TransportError::OtherRegisters);
        }
        device.restore_configuration(state.device_registers.as_bytes());
        if !device.restore_commanded_settings(state.commanded_settings.as_bytes()) {
            return Err(TransportError::WrongState);
        }
        let number = device.kind().number();
        let mut configuration = Configuration::new(&Identity {
            vendor: VENDOR,
            device: FIRST_DEVICE.saturating_add(number),
            class: device.kind().pci_class(),
            revision: 1,
            subsystem_vendor: VENDOR,
            subsystem: FIRST_DEVICE,
        });
        let msix = Arc::new(Msix::new(&host.interrupts, slot, &state.msix)?);
        configuration.add_bar(slot.first_bar(BAR_SIZE), host.bar_width);
        let capabilities = Capabilities::add(&mut configuration, &msix)?;
        let saved = state.configuration.as_bytes();
        // The write changes only bits that a guest can write. Any other difference means that the
        // state belongs to another device. The state of an unused device is empty.
        configuration.write(0, saved);
        if !saved.is_empty() && configuration.as_bytes() != saved {
            return Err(TransportError::WrongState);
        }
        let front_end = FrontEnd::new(
            host.memory.clone(),
            device,
            Arc::clone(&msix),
            Arc::clone(&host.waiting),
            &state.front_end,
        );
        let front_end = front_end.map_err(TransportError::Event)?;
        let signal = Arc::clone(front_end.signal());
        let inner = Mutex::new(Inner {
            configuration,
            capabilities,
            msix,
            front_end,
            doorbells: Doorbells::new(host.doorbells.clone()),
        });
        Ok(Self(Arc::new(PciTransport { inner, signal })))
    }

    /// Returns the PCI function for the bus. The function can be attached while the device is
    /// paused.
    #[must_use]
    pub fn function(&self) -> Arc<dyn Function> {
        self.0.clone()
    }

    /// Returns the state for a snapshot.
    #[must_use]
    pub fn state(&self) -> PciTransportState {
        let inner = self.0.inner();
        PciTransportState {
            configuration: inner.configuration.as_bytes().into(),
            msix: inner.msix.state(),
            front_end: inner.front_end.state(),
            device_registers: device_registers(inner.front_end.device()),
            commanded_settings: inner
                .front_end
                .device()
                .commanded_settings()
                .as_slice()
                .into(),
        }
    }

    /// Returns the device for use with a new transport. All state of the driver is discarded.
    #[must_use]
    pub fn into_device(self) -> Arc<dyn Device> {
        let mut inner = self.0.inner();
        let device = inner.front_end.unused_device();
        inner.place_doorbells();
        device
    }

    /// Resumes the device and returns its transport. The caller registers new doorbells with
    /// [`PciTransport::place_doorbells`].
    #[must_use]
    pub fn resume(self) -> Arc<PciTransport> {
        self.0.inner().front_end.resume();
        self.0
    }
}

impl Function for PciTransport {
    fn read_configuration(&self, offset: usize, data: &mut [u8]) {
        let mut inner = self.inner();
        inner.configuration.read(offset, data);
        if let Some(target) = inner.window_target(offset, data.len()) {
            inner.read_bar(target, data);
        }
    }

    fn write_configuration(&self, offset: usize, data: &[u8]) {
        let mut inner = self.inner();
        inner.configuration.write(offset, data);
        let control = inner
            .configuration
            .read_u16(inner.capabilities.msix_control);
        if control != inner.msix.control() {
            inner.msix.set_control(control);
        }
        if let Some(target) = inner.window_target(offset, data.len()) {
            inner.write_bar(target, data);
        }
        inner.place_doorbells();
    }

    fn has_live_configuration(&self) -> bool {
        // The window exposes a BAR register once the guest has set a length.
        let inner = self.inner();
        let length = inner
            .capabilities
            .window
            .saturating_add(Capabilities::WINDOW_LENGTH);
        inner.configuration.read_u32(length) != 0
    }

    fn bars(&self) -> BarRanges {
        let mut bars = [None; BAR_COUNT];
        bars[0] = self.inner().configuration.bar();
        bars
    }

    fn read_bar(&self, _bar: usize, offset: u64, data: &mut [u8]) {
        self.inner().read_bar(offset, data);
    }

    fn write_bar(&self, _bar: usize, offset: u64, data: &[u8]) {
        let mut inner = self.inner();
        inner.write_bar(offset, data);
        inner.place_doorbells();
    }
}

impl Inner {
    /// Reads from the BAR.
    fn read_bar(&mut self, offset: u64, data: &mut [u8]) {
        let Some((region, offset)) = Region::find(offset) else {
            return;
        };
        match region {
            Region::Common => {
                let offset = usize::try_from(offset).unwrap_or(usize::MAX);
                self.front_end.read(offset, data);
            }
            Region::Device => {
                data.fill(0);
                self.front_end.device().read_configuration(offset, data);
            }
            Region::InterruptStatus => {
                data.fill(0);
                if let (0, Some(status)) = (offset, data.first_mut()) {
                    *status = self.front_end.signal().take_interrupt_status();
                }
            }
            Region::Doorbells => data.fill(0),
            Region::MsixPending => self.msix.read_pending(offset, data),
            Region::MsixTable => self.msix.read_table(offset, data),
        }
    }

    /// Writes to the BAR.
    fn write_bar(&mut self, offset: u64, data: &[u8]) {
        let Some((region, offset)) = Region::find(offset) else {
            return;
        };
        match region {
            Region::Common => {
                let offset = usize::try_from(offset).unwrap_or(usize::MAX);
                self.front_end.write(offset, data);
            }
            Region::Device => self.front_end.device().write_configuration(offset, data),
            Region::Doorbells => self.ring(queue_of_doorbell(offset)),
            Region::MsixTable => self.msix.write_table(offset, data),
            Region::InterruptStatus | Region::MsixPending => {}
        }
    }

    /// Notifies the device of new chains. This path serves only writes that the hypervisor did not
    /// convert to an event, such as those through the configuration window.
    fn ring(&self, queue: usize) {
        let mut served = self.front_end.served_queues();
        if let Some((_, event)) = served.find(|(index, _)| *index == queue) {
            event.signal();
        }
    }

    /// Returns the BAR offset to which an access to the configuration space refers. The PCI
    /// configuration access capability gives a guest access to the BAR before the BAR has an
    /// address.
    fn window_target(&self, offset: usize, length: usize) -> Option<u64> {
        let register = |offset| self.capabilities.window.saturating_add(offset);
        let is_data = offset == register(Capabilities::WINDOW_DATA);
        let chosen = self
            .configuration
            .read_u32(register(Capabilities::WINDOW_LENGTH));
        let target = self
            .configuration
            .read_u32(register(Capabilities::WINDOW_OFFSET));
        let is_chosen = usize::try_from(chosen).is_ok_and(|chosen| chosen == length);
        let is_aligned = matches!(chosen, 1 | 2 | 4) && target.is_multiple_of(chosen);
        (is_data && is_chosen && is_aligned).then_some(target.into())
    }

    /// Moves the doorbells to the current BAR address, or removes them if the device serves no
    /// queues or the BAR is disabled.
    fn place_doorbells(&mut self) {
        let served = self.front_end.served_queues();
        let bar = self.configuration.bar().map(|bar| bar.start);
        self.doorbells.place(bar, served);
    }
}

#[cfg(test)]
mod tests;
