//! The parts that every machine has, independently of its spec: memory, buses, interrupts and PCI
//! slots.

mod host_devices;
mod hotplug;

use std::mem;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_bus::BusDevice;
use kiln_devices::{
    PanicListener, PowerSwitch, ProcessorController, ResetLine, Serial, SerialPeer, SerialState,
};
use kiln_hypervisor::{HypervisorError, Vcpu, Vm};
use kiln_identity::Identity;
use kiln_interrupts::InterruptRouter;
use kiln_memory::GuestMemory;
use kiln_passthrough::DmaSpace;
use kiln_pci::{BarWindow, ConfigurationMemory, PciBus, Slot};
use kiln_virtio::{
    Device, PausedTransport, PausingTransport, PciTransport, PciTransportState, TransportHost,
    WaitingDevices,
};

use host_devices::HostDevices;

pub(super) use host_devices::SlotlessDevice;
pub(crate) use hotplug::SlotDevice;

use super::MachineError;
use super::architecture::{BoardState, PlatformDevices};
use super::empty_vm::{EmptyVm, VmParts};
use super::large_bar_window::LargeBarWindow;
use super::state::VirtioState;
use super::virtio_devices::NewDevice;
use crate::events::EventSender;
use crate::{Devices, MachineEvent};

/// The time limit for all devices together to complete the requests of the guest.
pub(super) const REST_DEADLINE: Duration = Duration::from_secs(5);

/// A device after a wait for its requests. The result is an error if it still has some.
type PauseResult = (Slot, Result<PausedTransport, PausingTransport>);

/// The parts that every machine has.
pub(super) struct Board {
    /// The VM, without vCPUs.
    pub(super) vm: Arc<dyn Vm>,
    /// The device address spaces.
    pub(super) devices: Arc<Devices>,
    /// The connection of virtio devices to the guest.
    host: TransportHost,
    /// The devices that are not on the PCI bus.
    platform: PlatformDevices,
    /// The PCI bus.
    pci: Arc<PciBus>,
    /// The first vCPU, between [`Self::complete_vm`] and [`Self::create_vcpu`].
    first_vcpu: Option<Box<dyn Vcpu>>,
    /// The identity of the machine for the guest, after [`Self::complete_vm`].
    identity: Option<Identity>,
    /// The virtio devices with their slots.
    transports: Vec<(Slot, Arc<PciTransport>)>,
    /// The PCI devices of the host with their slots.
    host_devices: HostDevices,
    /// The free slots.
    free_slots: Vec<Slot>,
}

/// A virtio device at rest: it has no outstanding requests and does not process new ones.
#[derive(Debug)]
#[must_use = "the device stays at rest"]
pub(super) struct RestingDevice {
    /// The slot.
    slot: Slot,
    /// The transport, which connects the device to the guest.
    transport: PausedTransport,
}

impl ResetLine for EventSender {
    fn reset(&self) {
        self.send(MachineEvent::Reset);
    }
}

impl PanicListener for EventSender {
    fn guest_panicked(&self) {
        self.send(MachineEvent::GuestPanicked);
    }
}

impl PowerSwitch for EventSender {
    fn turn_off(&self) {
        self.send(MachineEvent::PowerOff);
    }
}

impl Board {
    /// Creates the board of an empty VM, without the devices of a spec. The caller must add the
    /// memory to the VM, and call [`Self::complete_vm`] and [`Self::connect_interrupts`] before the
    /// guest runs. `state` is the state of the devices on the board.
    pub(super) fn new(
        empty: EmptyVm,
        memory: GuestMemory,
        events: &EventSender,
        state: &BoardState,
    ) -> Result<Self, MachineError> {
        let EmptyVm { vm, pci, parts, .. } = empty;
        let large_bars = state.large_bar_window().map(LargeBarWindow::addresses);
        let host_devices = HostDevices::new(DmaSpace::new(memory.clone()), large_bars);
        let host = TransportHost {
            memory,
            doorbells: vm.clone().doorbells(),
            interrupts: InterruptRouter::new(vm.clone()),
            bar_width: state.bar_width(),
            waiting: Arc::new(WaitingDevices::new(events.signal())),
        };
        host.interrupts.postpone_connections();

        let devices = Arc::new(Devices::default());
        let in_memory: [(_, Arc<dyn BusDevice>); 2] = [
            (
                ConfigurationMemory::ADDRESSES,
                Arc::new(ConfigurationMemory(Arc::clone(&pci))),
            ),
            (
                PciBus::BAR_ADDRESSES,
                Arc::new(BarWindow::below_4_gib(Arc::clone(&pci))),
            ),
        ];
        let high = large_bars.map(|addresses| -> (_, Arc<dyn BusDevice>) {
            let window = BarWindow::above_ram(Arc::clone(&pci), addresses);
            (addresses, Arc::new(window))
        });
        for (addresses, device) in in_memory.into_iter().chain(high) {
            devices.memory.insert(addresses, device)?;
        }
        let platform = PlatformDevices::new(&vm, &pci, &host.interrupts, &devices, events, state)?;
        let mut free_slots: Vec<_> = Slot::all().collect();
        free_slots.reverse();
        let mut board = Self {
            vm,
            devices,
            host,
            platform,
            pci,
            first_vcpu: None,
            identity: None,
            transports: Vec::new(),
            host_devices,
            free_slots,
        };
        if let Some(parts) = parts {
            board.add_vm_parts(parts);
        }
        Ok(board)
    }

    /// Creates the identity and the first vCPU, unless they were created in advance.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses an operation.
    pub(super) fn complete_vm(&mut self) -> Result<(), MachineError> {
        if self.identity.is_none() {
            self.add_vm_parts(VmParts::new(&self.vm)?);
        }
        Ok(())
    }

    /// Prepares the PCI bus for a guest that boots, and therefore reads all configuration spaces.
    /// The call is only useful before the first run of a vCPU.
    pub(super) fn prepare_enumeration(&self) {
        self.pci.map_configuration_pages();
    }

    /// Adds the identity and the first vCPU.
    fn add_vm_parts(&mut self, parts: VmParts) {
        self.first_vcpu = Some(parts.first_vcpu);
        self.identity = Some(parts.identity);
    }

    /// Adds the serial port with a peer.
    pub(super) fn add_serial(
        &mut self,
        peer: Box<dyn SerialPeer>,
        state: SerialState,
    ) -> Result<Arc<Serial>, MachineError> {
        self.platform.add_serial(&self.devices, peer, state)
    }

    /// Creates the vCPU with this index. The first one exists after [`Self::complete_vm`].
    pub(super) fn create_vcpu(&mut self, index: u32) -> Result<Box<dyn Vcpu>, HypervisorError> {
        match self.first_vcpu.take_if(|_| index == 0) {
            Some(vcpu) => Ok(vcpu),
            None => self.vm.create_vcpu(index),
        }
    }

    /// Presses the power button.
    pub(super) fn press_power_button(&self) {
        self.platform.press_power_button();
    }

    /// Notifies the guest that the identity of its machine has changed. The guest handles this
    /// interrupt first when it runs.
    pub(super) fn notify_of_identity(&self) {
        self.platform.notify_of_identity();
    }

    /// Adds a virtio device in the next PCI slot. The guest enumerates the devices in this order.
    pub(super) fn add_virtio(&mut self, device: Arc<dyn Device>) -> Result<(), MachineError> {
        let slot = self.take_slot()?;
        self.connect_unused(slot, device)
    }

    /// Adds the virtio devices of a saved machine in their previous slots.
    ///
    /// # Errors
    ///
    /// Fails if the states do not match the devices.
    pub(super) fn restore_virtio(
        &mut self,
        devices: Vec<NewDevice>,
        states: &[VirtioState],
    ) -> Result<Vec<RestingDevice>, MachineError> {
        if devices.len() != states.len() {
            return Err(MachineError::WrongState {
                problem: "the number of devices differs from the spec",
            });
        }
        let devices = devices.into_iter().zip(states);
        devices
            .map(|(NewDevice { device, subject }, state)| {
                let position = self
                    .free_slots
                    .iter()
                    .position(|slot| slot.number() == state.slot);
                let position = position.ok_or(MachineError::WrongState {
                    problem: "the PCI slot of a device is invalid or already in use",
                })?;
                let slot = self.free_slots.remove(position);
                self.connect(slot, device, &state.transport)
                    .map_err(|error| subject.error_of_restore(error))
            })
            .collect()
    }

    /// Adds a virtio device in its initial state.
    fn connect_unused(&mut self, slot: Slot, device: Arc<dyn Device>) -> Result<(), MachineError> {
        let state = PciTransportState::new(&*device);
        let device = self.connect(slot, device, &state)?;
        self.transports.push((slot, device.transport.resume()));
        Ok(())
    }

    /// Adds a virtio device at rest.
    fn connect(
        &self,
        slot: Slot,
        device: Arc<dyn Device>,
        state: &PciTransportState,
    ) -> Result<RestingDevice, MachineError> {
        let transport = PausedTransport::new(&self.host, device, slot, state)?;
        self.pci.insert(slot, transport.function())?;
        Ok(RestingDevice { slot, transport })
    }

    /// Returns the addresses for large BARs of PCI devices of the host, if the machine has any.
    pub(super) fn large_bar_window(&self) -> Option<LargeBarWindow> {
        self.platform.portable.large_bar_window
    }

    /// Returns whether the guest kernel has panicked since the boot.
    pub(super) fn has_panicked(&self) -> bool {
        self.platform.portable.has_panicked()
    }

    /// Returns the hotplug registers of the vCPUs, if the machine supports hotplug of vCPUs.
    pub(super) fn processor_controller(&self) -> Option<&Arc<ProcessorController>> {
        self.platform.portable.processor_controller.as_ref()
    }

    /// Returns the guest memory.
    pub(super) fn memory(&self) -> &GuestMemory {
        &self.host.memory
    }

    /// Returns the state of all devices. `devices` must contain all virtio devices. A part of the
    /// state can be in the guest memory, which must therefore be saved afterwards.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot read the state of the interrupt controller.
    pub(super) fn state(&self, devices: &[RestingDevice]) -> Result<BoardState, MachineError> {
        let virtio = devices.iter().map(|device| VirtioState {
            slot: device.slot.number(),
            transport: device.transport.state(),
        });
        self.platform.state(virtio.collect())
    }

    /// Sets the state of the interrupt controller. The vCPUs must already have their state.
    ///
    /// # Errors
    ///
    /// Fails if the state is invalid.
    pub(super) fn restore_interrupts(&self, state: &BoardState) -> Result<(), MachineError> {
        self.platform.restore_interrupts(state)
    }

    /// Resumes devices that are at rest. The vCPUs must already have their state, which contains
    /// pending interrupts.
    pub(super) fn wake(&mut self, devices: Vec<RestingDevice>) {
        for RestingDevice { slot, transport } in devices {
            self.transports.push((slot, transport.resume()));
        }
        self.platform.portable.interrupt_again();
    }

    /// Registers the doorbells of the running devices with the hypervisor. The guest may already be
    /// running; its notifications are only slower until then.
    pub(super) fn place_doorbells(&self) {
        for (_, transport) in &self.transports {
            transport.place_doorbells();
        }
    }

    /// Returns whether a device may be waiting for a resource that the host lacked.
    pub(super) fn has_waiting_devices(&self) -> bool {
        self.host.waiting.is_any()
    }

    /// Starts the devices that are waiting for a resource of the host.
    pub(super) fn start_waiting_devices(&self) {
        if self.host.waiting.take() {
            for (_, transport) in &self.transports {
                transport.start_waiting();
            }
        }
    }

    /// Connects the interrupts of the devices to the guest.
    ///
    /// The vCPU threads of a restore may still be setting the state of their vCPUs, which
    /// overwrites earlier interrupts. No necessary interrupt is lost: the devices are at rest, and
    /// [`Self::wake`] raises their interrupts again once the vCPUs have their state.
    ///
    /// All interrupts are connected at once, because the hypervisor needs about the same time to
    /// replace the routes of one device as those of all.
    pub(super) fn connect_interrupts(&self) -> Result<(), MachineError> {
        Ok(self.host.interrupts.connect_postponed()?)
    }

    /// Brings all virtio devices to rest. The vCPUs must be paused.
    ///
    /// # Errors
    ///
    /// Fails if a device exceeds the time limit. All devices resume in this case.
    pub(super) fn rest(&mut self) -> Result<Vec<RestingDevice>, MachineError> {
        self.rest_or_unblock(|| false)
    }

    /// Like [`Self::rest`], but calls `unblock` if a device exceeds the time limit. If this returns
    /// true, the devices have the same time again.
    ///
    /// A device that waits for missing memory cannot resume either, so the memory must be given up
    /// before that.
    fn rest_or_unblock(
        &mut self,
        unblock: impl FnOnce() -> bool,
    ) -> Result<Vec<RestingDevice>, MachineError> {
        let mut paused = self.pause_transports(REST_DEADLINE);
        if paused.iter().any(|(_, result)| result.is_err()) && unblock() {
            paused = wait_again(paused, REST_DEADLINE);
        }
        let stuck = paused.iter().find(|(_, result)| result.is_err());
        let Some(slot) = stuck.map(|(slot, _)| slot.number()) else {
            let resting = paused.into_iter().filter_map(|(slot, result)| {
                let transport = result.ok()?;
                Some(RestingDevice { slot, transport })
            });
            return Ok(resting.collect());
        };
        // The devices keep the order of the spec.
        for (slot, result) in paused {
            let transport = match result {
                Ok(paused) => paused.resume(),
                Err(pausing) => pausing.cancel(),
            };
            self.transports.push((slot, transport));
        }
        Err(MachineError::DeviceStuck { slot, device: None })
    }

    /// Pauses all virtio devices, and waits for them together for at most `limit`. The caller owns
    /// the devices afterwards, in the order of the spec. The result is an error for each device
    /// that still has requests.
    pub(super) fn pause_transports(&mut self, limit: Duration) -> Vec<PauseResult> {
        // All devices are stopped before the first wait.
        let transports = mem::take(&mut self.transports);
        let pausing: Vec<_> = transports
            .into_iter()
            .map(|(slot, transport)| (slot, transport.pause()))
            .collect();
        let pausing = pausing
            .into_iter()
            .map(|(slot, transport)| (slot, Err(transport)));
        wait_again(pausing.collect(), limit)
    }

    /// Allows the devices to drop the requests that they cannot complete at present. The guest must
    /// not continue.
    pub(super) fn abandon_requests(&self) {
        for (_, transport) in &self.transports {
            transport.abandon_requests();
        }
    }

    /// Resets the board for a new guest. The vCPUs must be paused.
    ///
    /// The devices first complete the requests of the previous guest. Only those that a device
    /// cannot complete at present are dropped. If a device exceeds the time limit, `unblock` is
    /// called once, and returns whether another wait is useful.
    ///
    /// # Errors
    ///
    /// Fails if a device exceeds the time limit ([`MachineError::DeviceStuck`]), or if the host
    /// refuses an operation. The board is then unusable.
    pub(super) fn reset(&mut self, unblock: impl FnOnce() -> bool) -> Result<(), MachineError> {
        self.host_devices.stop()?;
        self.abandon_requests();
        for RestingDevice { slot, transport } in self.rest_or_unblock(unblock)? {
            self.pci.remove(slot);
            self.connect_unused(slot, transport.into_device())?;
        }
        // The new functions must not connect to the interrupts of the previous guest.
        self.platform.reset()?;
        self.reset_host_devices()
    }
}

/// Waits together for the devices that still have requests, for at most `limit`.
fn wait_again(paused: Vec<PauseResult>, limit: Duration) -> Vec<PauseResult> {
    let deadline = Instant::now() + limit;
    let paused = paused.into_iter().map(|(slot, result)| {
        let left = deadline.saturating_duration_since(Instant::now());
        (slot, result.or_else(|pausing| pausing.wait(left)))
    });
    paused.collect()
}
