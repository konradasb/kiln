//! The devices of a PC that every machine has, and that are not on the PCI bus.

use std::ops::Not;
use std::sync::Arc;

use kiln_bus::BusDevice;
use kiln_devices::{
    AcpiTimer, Clock, InterruptLine, KeyboardController, PanicDevice, PowerControl,
    ProcessorController, ProcessorControllerState, Serial, SerialPeer, SerialState, SlotController,
    SlotControllerState,
};
use kiln_hypervisor::Vm;
use kiln_interrupts::{InterruptRouter, IoApic, IoApicState};
use kiln_passthrough::PinConnection;
use kiln_pci::{BarWidth, ConfigurationPorts, PciBus, Slot};
use kiln_spec::{CpuSpec, VmSpec};
use serde::{Deserialize, Serialize};

use super::firmware::{
    IDENTITY_INTERRUPT, POWER_BUTTON_INTERRUPT, PROCESSOR_INTERRUPT, SLOT_INTERRUPT, pin_interrupt,
};
use crate::Devices;
use crate::events::EventSender;
use crate::machine::MachineError;
use crate::machine::interrupt_input::InterruptInput;
use crate::machine::large_bar_window::LargeBarWindow;
use crate::machine::state::VirtioState;

/// The state of the devices on the board. The default is the state before the first boot.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::machine) struct BoardState {
    /// The serial port.
    pub(in crate::machine) serial: SerialState,
    /// The I/O APIC.
    io_apic: IoApicState,
    /// The virtio devices, in the order of the spec.
    pub(in crate::machine) virtio: Vec<VirtioState>,
    /// The hotplug registers of the PCI slots, if the machine supports hotplug of devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    slots: Option<SlotControllerState>,
    /// The hotplug registers of the vCPUs, if their number can change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    processors: Option<ProcessorControllerState>,
    /// The hardware that only firmware uses, if the guest boots through firmware.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    firmware_hardware: Option<FirmwareHardwareState>,
    /// Whether the guest kernel has panicked. Such a guest can stay halted.
    #[serde(default, skip_serializing_if = "Not::not")]
    has_panicked: bool,
    /// The addresses for large BARs, if the machine can have PCI devices of the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    large_bar_window: Option<LargeBarWindow>,
}

/// The state of the hardware that only firmware uses.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct FirmwareHardwareState {
    /// The address port of the PCI configuration ports.
    configuration_address: u32,
}

impl BoardState {
    /// Returns the state of a new board.
    pub(in crate::machine) fn of_new(
        spec: &VmSpec,
        large_bar_window: Option<LargeBarWindow>,
    ) -> Self {
        let CpuSpec { count, max, .. } = spec.cpu;
        Self {
            slots: spec.lifecycle.hotplug.then(SlotControllerState::default),
            processors: max.map(|max| ProcessorControllerState::at_boot(count, max)),
            io_apic: if spec.host_devices.is_empty() {
                IoApicState::default()
            } else {
                IoApicState::with_pci_lines()
            },
            firmware_hardware: spec.boot.firmware.is_some().then(Default::default),
            large_bar_window,
            ..Self::default()
        }
    }

    /// Succeeds, because only one hypervisor runs such machines.
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the method for aarch64 can fail, and has the same signature"
    )]
    pub(in crate::machine) fn check_hypervisor(&self) -> Result<(), MachineError> {
        Ok(())
    }

    /// Returns the size of the address in the BARs of the virtio devices, and of the PCI devices of
    /// the host without a [`Self::large_bar_window`]. `rust-hypervisor-firmware` can access only
    /// the first 4 GiB.
    pub(in crate::machine) fn bar_width(&self) -> BarWidth {
        match self.firmware_hardware {
            Some(_) => BarWidth::Bits32,
            None => BarWidth::Bits64,
        }
    }

    /// Returns the addresses for large BARs, which the firmware tables of the guest declare.
    pub(in crate::machine) fn large_bar_window(&self) -> Option<LargeBarWindow> {
        self.large_bar_window
    }

    /// Returns whether the hotplug state of the vCPUs matches the spec.
    pub(in crate::machine) fn has_processor_state_of(&self, spec: &CpuSpec) -> bool {
        match (&self.processors, spec.max) {
            (Some(state), Some(max)) => state.is_of(spec.count, max),
            (None, None) => true,
            _ => false,
        }
    }
}

/// The devices of a PC. The keyboard controller, the power control and the clock have no state, so
/// only the bus refers to them.
pub(in crate::machine) struct PlatformDevices {
    /// The I/O APIC, which converts the lines of non-PCI devices to interrupts.
    io_apic: Arc<IoApic>,
    /// The pvpanic device, which records a panic of the guest kernel.
    panic_device: Arc<PanicDevice>,
    /// The hotplug registers of the PCI slots, if the machine supports hotplug of devices.
    slot_controller: Option<Arc<SlotController>>,
    /// The hotplug registers of the vCPUs, if their number can change.
    processor_controller: Option<Arc<ProcessorController>>,
    /// The PCI configuration ports, if the guest boots through firmware.
    configuration_ports: Option<Arc<ConfigurationPorts>>,
    /// The serial port, after it has been added.
    serial: Option<Arc<Serial>>,
    /// The interrupt line of the power button.
    power_button_line: InterruptInput,
    /// The interrupt line that signals a new identity.
    identity_line: InterruptInput,
    /// The addresses for large BARs, which the state includes.
    large_bar_window: Option<LargeBarWindow>,
}

impl PlatformDevices {
    /// Adds the devices to the address spaces, except the serial port.
    pub(in crate::machine) fn new(
        _vm: &Arc<dyn Vm>,
        pci: &Arc<PciBus>,
        interrupts: &Arc<InterruptRouter>,
        devices: &Devices,
        events: &EventSender,
        state: &BoardState,
    ) -> Result<Self, MachineError> {
        let io_apic = Arc::new(IoApic::new(interrupts, &state.io_apic)?);
        devices.memory.insert(IoApic::ADDRESSES, io_apic.clone())?;
        // The devices are new, so they have no other interrupt controller.
        let _ = devices.level_interrupts.set(io_apic.clone());
        let panic_device = Arc::new(PanicDevice::new(
            Box::new(events.clone()),
            state.has_panicked,
        ));
        let at_ports: [(_, Arc<dyn BusDevice>); 4] = [
            (Clock::PORTS, Arc::new(Clock::default())),
            (
                KeyboardController::PORTS,
                Arc::new(KeyboardController::new(Box::new(events.clone()))),
            ),
            (
                PowerControl::PORTS,
                Arc::new(PowerControl::new(Box::new(events.clone()))),
            ),
            (PanicDevice::PORTS, panic_device.clone()),
        ];
        for (ports, device) in at_ports {
            devices.ports.insert(ports, device)?;
        }
        let slots = state.slots.clone();
        let slots = slots.map(|state| add_slot_controller(state, &io_apic, devices, events));
        let processors = state.processors.clone();
        let processors =
            processors.map(|state| add_processor_controller(state, &io_apic, devices, events));
        let hardware = state.firmware_hardware;
        let hardware = hardware.map(|state| add_firmware_hardware(state, pci, devices));
        Ok(Self {
            power_button_line: input_of(&io_apic, POWER_BUTTON_INTERRUPT)?,
            identity_line: input_of(&io_apic, IDENTITY_INTERRUPT)?,
            large_bar_window: state.large_bar_window,
            io_apic,
            panic_device,
            slot_controller: slots.transpose()?,
            processor_controller: processors.transpose()?,
            configuration_ports: hardware.transpose()?,
            serial: None,
        })
    }

    /// Adds the serial port with a peer.
    pub(in crate::machine) fn add_serial(
        &mut self,
        devices: &Devices,
        peer: Box<dyn SerialPeer>,
        state: SerialState,
    ) -> Result<Arc<Serial>, MachineError> {
        let line = Box::new(input_of(&self.io_apic, Serial::INTERRUPT)?);
        let serial = Arc::new(Serial::new(state, peer, line));
        devices.ports.insert(Serial::PORTS, serial.clone())?;
        self.serial = Some(Arc::clone(&serial));
        Ok(serial)
    }

    /// Returns the hotplug registers of the PCI slots, if the machine supports hotplug of devices.
    pub(in crate::machine) fn slot_controller(&self) -> Option<&Arc<SlotController>> {
        self.slot_controller.as_ref()
    }

    /// Returns the addresses for large BARs of PCI devices of the host, if the machine has any.
    pub(in crate::machine) fn large_bar_window(&self) -> Option<LargeBarWindow> {
        self.large_bar_window
    }

    /// Returns the hotplug registers of the vCPUs, if their number can change.
    pub(in crate::machine) fn processor_controller(&self) -> Option<&Arc<ProcessorController>> {
        self.processor_controller.as_ref()
    }

    /// Presses the power button. ACPI has no event for the release of the button.
    pub(in crate::machine) fn press_power_button(&self) {
        self.power_button_line.raise();
    }

    /// Notifies the guest that the identity of its machine has changed. The guest handles this
    /// interrupt first when it runs.
    pub(in crate::machine) fn notify_of_identity(&self) {
        self.identity_line.raise();
    }

    /// Returns whether the guest kernel has panicked since the boot.
    pub(in crate::machine) fn has_panicked(&self) -> bool {
        self.panic_device.has_panicked()
    }

    /// Returns the state of the board, with that of the virtio devices.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the method for aarch64 can fail, and has the same signature"
    )]
    pub(in crate::machine) fn state(
        &self,
        virtio: Vec<VirtioState>,
    ) -> Result<BoardState, MachineError> {
        // The I/O APIC must be saved last, because the other devices raise interrupts there.
        Ok(BoardState {
            serial: self
                .serial
                .as_ref()
                .map_or_else(SerialState::default, |serial| serial.state()),
            slots: self
                .slot_controller
                .as_ref()
                .map(|controller| controller.saved_state()),
            processors: self
                .processor_controller
                .as_ref()
                .map(|controller| controller.saved_state()),
            firmware_hardware: self.configuration_ports.as_ref().map(|ports| {
                FirmwareHardwareState {
                    configuration_address: ports.address(),
                }
            }),
            has_panicked: self.panic_device.has_panicked(),
            large_bar_window: self.large_bar_window,
            io_apic: self.io_apic.state(),
            virtio,
        })
    }

    /// Sets the state of the interrupt controller. On x86-64, the I/O APIC already has its state,
    /// and the local APICs belong to the vCPUs.
    #[expect(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        reason = "the method for aarch64 can fail, and has the same signature"
    )]
    pub(in crate::machine) fn restore_interrupts(
        &self,
        _state: &BoardState,
    ) -> Result<(), MachineError> {
        Ok(())
    }

    /// Returns the connection for the interrupt pin of a PCI device in a slot, if the machine was
    /// created with lines for such pins.
    pub(in crate::machine) fn pin_connection(&self, slot: Slot) -> Option<PinConnection> {
        self.io_apic.has_pci_lines().then(|| PinConnection {
            controller: self.io_apic.clone(),
            line: pin_interrupt(slot),
        })
    }

    /// Raises the pending interrupts again after a restore of the vCPUs.
    pub(in crate::machine) fn interrupt_again(&self) {
        if let Some(serial) = &self.serial {
            serial.interrupt_again();
        }
        if let Some(controller) = &self.slot_controller {
            controller.interrupt_again();
        }
        if let Some(controller) = &self.processor_controller {
            controller.interrupt_again();
        }
    }

    /// Resets the devices for a new guest.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses an operation.
    pub(in crate::machine) fn reset(&self) -> Result<(), MachineError> {
        self.io_apic.reset()?;
        self.panic_device.reset();
        if let Some(serial) = &self.serial {
            serial.reset();
        }
        if let Some(controller) = &self.slot_controller {
            controller.reset();
        }
        if let Some(ports) = &self.configuration_ports {
            ports.reset();
        }
        Ok(())
    }
}

/// Adds the hotplug registers of the PCI slots.
fn add_slot_controller(
    state: SlotControllerState,
    io_apic: &IoApic,
    devices: &Devices,
    events: &EventSender,
) -> Result<Arc<SlotController>, MachineError> {
    let line = Box::new(input_of(io_apic, SLOT_INTERRUPT)?);
    let controller = SlotController::new(state, line, Box::new(events.clone()));
    let controller = Arc::new(controller);
    let ports = SlotController::PORTS;
    devices.ports.insert(ports, controller.clone())?;
    Ok(controller)
}

/// Adds the hotplug registers of the vCPUs.
fn add_processor_controller(
    state: ProcessorControllerState,
    io_apic: &IoApic,
    devices: &Devices,
    events: &EventSender,
) -> Result<Arc<ProcessorController>, MachineError> {
    let ports = state.registers_at(ProcessorController::FIRST_PORT);
    let line = Box::new(input_of(io_apic, PROCESSOR_INTERRUPT)?);
    let controller = ProcessorController::new(state, line, Box::new(events.clone()));
    let controller = Arc::new(controller);
    devices.ports.insert(ports, controller.clone())?;
    Ok(controller)
}

/// Adds the hardware that only firmware uses. Returns the PCI configuration ports, the only part
/// with a state.
fn add_firmware_hardware(
    state: FirmwareHardwareState,
    pci: &Arc<PciBus>,
    devices: &Devices,
) -> Result<Arc<ConfigurationPorts>, MachineError> {
    pci.identify_to_firmware();
    let ports = ConfigurationPorts::new(Arc::clone(pci), state.configuration_address);
    let ports = Arc::new(ports);
    devices
        .ports
        .insert(ConfigurationPorts::PORTS, ports.clone())?;
    let timer = Arc::new(AcpiTimer::start());
    devices.ports.insert(AcpiTimer::PORTS, timer)?;
    Ok(ports)
}

/// Returns the input line for an interrupt.
fn input_of(io_apic: &IoApic, interrupt: u32) -> Result<InterruptInput, MachineError> {
    Ok(InterruptInput(io_apic.signal(interrupt)?))
}
