//! The devices that every aarch64 machine has, and that are not on the PCI bus.

use std::ops::Not;
use std::panic::resume_unwind;
use std::sync::Arc;
use std::thread;

use kiln_bus::BusDevice;
use kiln_devices::{
    EfiClock, InterruptLine, PanicDevice, PowerButton, PowerButtonState, PrimeCellClock,
    ProcessorController, ProcessorControllerState, Serial, SerialPeer, SerialState, SlotController,
    SlotControllerState,
};
use kiln_hypervisor::{HypervisorError, InterruptControllerState, SavableInterruptController, Vm};
use kiln_interrupts::InterruptRouter;
use kiln_passthrough::PinConnection;
use kiln_pci::{BarWidth, PciBus, Slot};
use kiln_spec::{CpuSpec, VmSpec};
use serde::{Deserialize, Serialize};

use super::addresses::{
    CLOCK, EFI_CLOCK, IDENTITY_INTERRUPT, PANIC_DEVICE, POWER_BUTTON, POWER_BUTTON_INTERRUPT,
    PROCESSOR_CONTROLLER, PROCESSOR_INTERRUPT, SERIAL_INTERRUPT, SERIAL_PORT, SLOT_CONTROLLER,
    SLOT_INTERRUPT,
};
use crate::Devices;
use crate::events::EventSender;
use crate::machine::MachineError;
use crate::machine::interrupt_input::InterruptInput;
use crate::machine::large_bar_window::LargeBarWindow;
use crate::machine::state::VirtioState;
use crate::system;

/// The state of the devices on the board. The default is the state before the first boot.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::machine) struct BoardState {
    /// The serial port.
    pub(in crate::machine) serial: SerialState,
    /// The power button.
    power_button: PowerButtonState,
    /// The interrupt controller. It is `None` only before the first boot.
    interrupt_controller: Option<InterruptControllerState>,
    /// The virtio devices, in the order of the spec.
    pub(in crate::machine) virtio: Vec<VirtioState>,
    /// The hotplug registers of the PCI slots, if the machine supports hotplug of devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    slots: Option<SlotControllerState>,
    /// The hotplug registers of the vCPUs, if their number can change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    processors: Option<ProcessorControllerState>,
    /// Whether the guest kernel has panicked. Such a guest can stay halted.
    #[serde(default, skip_serializing_if = "Not::not")]
    has_panicked: bool,
    /// The addresses for large BARs, if the machine can have PCI devices of the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    large_bar_window: Option<LargeBarWindow>,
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
            large_bar_window,
            ..Self::default()
        }
    }

    /// Checks that the state is from the hypervisor of this system.
    ///
    /// # Errors
    ///
    /// Fails if another hypervisor has saved the interrupt controller.
    pub(in crate::machine) fn check_hypervisor(&self) -> Result<(), MachineError> {
        let Some(interrupts) = &self.interrupt_controller else {
            return Ok(());
        };
        let is_opaque = interrupts.opaque.is_some();
        if is_opaque == system::HAS_OPAQUE_INTERRUPT_STATE {
            return Ok(());
        }
        Err(MachineError::OtherHypervisor {
            system: if is_opaque { "macOS" } else { "Linux" },
        })
    }

    /// Returns the size of the address in the BARs of the PCI devices.
    #[expect(
        clippy::unused_self,
        reason = "the method for x86-64 depends on the state, and has the same signature"
    )]
    pub(in crate::machine) fn bar_width(&self) -> BarWidth {
        BarWidth::Bits64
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

/// The power button, which depends on the description of the hardware.
enum PowerInput {
    /// A line of a GPIO controller, in a machine with a device tree.
    Controller(Arc<PowerButton>),
    /// An event in the ACPI tables, which has its own interrupt line.
    Event(InterruptInput),
}

/// The platform devices. The clocks have no state, so only the bus refers to them.
pub(in crate::machine) struct PlatformDevices {
    /// The VM, which contains the interrupt controller.
    vm: Arc<dyn Vm>,
    /// The connections to the interrupt controller.
    interrupts: Arc<InterruptRouter>,
    /// The power button.
    power_button: PowerInput,
    /// The pvpanic device, which records a panic of the guest kernel.
    panic_device: Arc<PanicDevice>,
    /// The hotplug registers of the PCI slots, if the machine supports hotplug of devices.
    slot_controller: Option<Arc<SlotController>>,
    /// The hotplug registers of the vCPUs, if their number can change.
    processor_controller: Option<Arc<ProcessorController>>,
    /// The serial port, after it has been added.
    serial: Option<Arc<Serial>>,
    /// The interrupt line that signals a new identity.
    identity_line: InterruptInput,
    /// The addresses for large BARs, which the state includes.
    large_bar_window: Option<LargeBarWindow>,
}

impl PlatformDevices {
    /// Adds the devices to the address spaces, except the serial port.
    pub(in crate::machine) fn new(
        vm: &Arc<dyn Vm>,
        _pci: &Arc<PciBus>,
        interrupts: &Arc<InterruptRouter>,
        devices: &Devices,
        events: &EventSender,
        state: &BoardState,
    ) -> Result<Self, MachineError> {
        let input = |interrupt| InterruptInput(interrupts.pin(interrupt));
        let button_input = input(POWER_BUTTON_INTERRUPT);
        let panic_device = Arc::new(PanicDevice::new(
            Box::new(events.clone()),
            state.has_panicked,
        ));
        let mut in_memory: Vec<(_, Arc<dyn BusDevice>)> =
            vec![(PANIC_DEVICE, panic_device.clone())];
        let mut slot_controller = None;
        if let Some(slots) = state.slots.clone() {
            let line = Box::new(input(SLOT_INTERRUPT));
            let controller = SlotController::new(slots, line, Box::new(events.clone()));
            let controller = slot_controller.insert(Arc::new(controller));
            in_memory.push((SLOT_CONTROLLER, controller.clone()));
        }
        let mut processor_controller = None;
        if let Some(vcpus) = state.processors.clone() {
            let registers = vcpus.registers_at(PROCESSOR_CONTROLLER);
            let line = Box::new(input(PROCESSOR_INTERRUPT));
            let controller = ProcessorController::new(vcpus, line, Box::new(events.clone()));
            let controller = processor_controller.insert(Arc::new(controller));
            in_memory.push((registers, controller.clone()));
        }
        let has_acpi = slot_controller.is_some() || processor_controller.is_some();
        let power_button = if has_acpi {
            in_memory.push((EFI_CLOCK, Arc::new(EfiClock::default())));
            PowerInput::Event(button_input)
        } else {
            let button = PowerButton::new(state.power_button, Box::new(button_input));
            let button = Arc::new(button);
            in_memory.push((POWER_BUTTON, button.clone()));
            in_memory.push((CLOCK, Arc::new(PrimeCellClock::default())));
            PowerInput::Controller(button)
        };
        for (addresses, device) in in_memory {
            devices.memory.insert(addresses, device)?;
        }
        Ok(Self {
            vm: Arc::clone(vm),
            interrupts: Arc::clone(interrupts),
            power_button,
            panic_device,
            slot_controller,
            processor_controller,
            serial: None,
            identity_line: input(IDENTITY_INTERRUPT),
            large_bar_window: state.large_bar_window,
        })
    }

    /// Adds the serial port with a peer.
    pub(in crate::machine) fn add_serial(
        &mut self,
        devices: &Devices,
        peer: Box<dyn SerialPeer>,
        state: SerialState,
    ) -> Result<Arc<Serial>, MachineError> {
        let line = Box::new(InterruptInput(self.interrupts.pin(SERIAL_INTERRUPT)));
        let serial = Arc::new(Serial::new(state, peer, line));
        devices.memory.insert(SERIAL_PORT, serial.clone())?;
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

    /// Presses the power button.
    pub(in crate::machine) fn press_power_button(&self) {
        match &self.power_button {
            PowerInput::Controller(button) => button.press(),
            PowerInput::Event(line) => line.raise(),
        }
    }

    /// Notifies the guest that the identity of its machine has changed. The guest handles this
    /// interrupt when it runs.
    pub(in crate::machine) fn notify_of_identity(&self) {
        // The driver of Linux 6.18 (`vmgenid.c`) crashes if the interrupt is already pending when
        // the driver enables it. A driver reads the identity first, so an earlier interrupt is
        // unnecessary.
        if self
            .vm
            .is_interrupt_enabled(IDENTITY_INTERRUPT)
            .unwrap_or(true)
        {
            self.identity_line.raise();
        }
    }

    /// Returns whether the guest kernel has panicked since the boot.
    pub(in crate::machine) fn has_panicked(&self) -> bool {
        self.panic_device.has_panicked()
    }

    /// Returns the state of the board, with that of the virtio devices. The interrupt controller
    /// also writes a part of its state to the guest memory.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot read the state of the interrupt controller.
    pub(in crate::machine) fn state(
        &self,
        virtio: Vec<VirtioState>,
    ) -> Result<BoardState, MachineError> {
        // All devices raise interrupts, so the interrupt controller must be saved last.
        Ok(BoardState {
            serial: self
                .serial
                .as_ref()
                .map_or_else(SerialState::default, |serial| serial.state()),
            power_button: match &self.power_button {
                PowerInput::Controller(button) => button.state(),
                PowerInput::Event(_) => PowerButtonState::default(),
            },
            slots: self
                .slot_controller
                .as_ref()
                .map(|controller| controller.saved_state()),
            processors: self
                .processor_controller
                .as_ref()
                .map(|controller| controller.saved_state()),
            has_panicked: self.panic_device.has_panicked(),
            large_bar_window: self.large_bar_window,
            virtio,
            interrupt_controller: Some(self.savable_interrupts()?.save_interrupt_controller()?),
        })
    }

    /// Returns the access to the state of the interrupt controller.
    fn savable_interrupts(&self) -> Result<&dyn SavableInterruptController, HypervisorError> {
        let controller = self.vm.savable_interrupt_controller();
        controller.ok_or(HypervisorError::MissingCapability {
            capability: "snapshots of the interrupt controller",
        })
    }

    /// Sets the state of the interrupt controller after a restore of the vCPUs. The guest memory
    /// must be accessible.
    ///
    /// # Errors
    ///
    /// Fails if the state is invalid.
    pub(in crate::machine) fn restore_interrupts(
        &self,
        state: &BoardState,
    ) -> Result<(), MachineError> {
        let state = state.interrupt_controller.as_ref();
        let state = state.ok_or(MachineError::WrongState {
            problem: "the state of the interrupt controller is missing",
        })?;
        let controller = self.savable_interrupts()?;
        // KVM reads the tables from the guest memory, and must wait if a pager has not provided it
        // yet. KVM fails if this thread has pending work in the meantime, such as the cleanup of
        // an io_uring that the thread created for an earlier VM. KVM cannot repeat the operation,
        // because it clears pending interrupts in the memory. A new thread has no such work.
        thread::scope(|scope| {
            let restore = || controller.restore_interrupt_controller(state);
            let thread = kiln_thread::thread("interrupts").spawn_scoped(scope, restore);
            let thread = thread.map_err(MachineError::exhausted("to start a thread"))?;
            let restored = thread.join().unwrap_or_else(|panic| resume_unwind(panic));
            restored.map_err(MachineError::InterruptController)
        })
    }

    /// Returns the connection for the interrupt pin of a PCI device in a slot. Kiln supports only
    /// messages on aarch64.
    #[expect(clippy::unused_self, reason = "x86-64 has such a connection")]
    pub(in crate::machine) fn pin_connection(&self, _slot: Slot) -> Option<PinConnection> {
        None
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
        self.vm.reset_interrupt_controller()?;
        if let PowerInput::Controller(button) = &self.power_button {
            button.reset();
        }
        self.panic_device.reset();
        if let Some(serial) = &self.serial {
            serial.reset();
        }
        if let Some(controller) = &self.slot_controller {
            controller.reset();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kiln_error_codes::ErrorCode;

    use super::*;

    /// Returns the state of a board whose interrupt controller has been saved by one of the two
    /// hypervisors.
    fn state(is_opaque: bool) -> BoardState {
        BoardState {
            interrupt_controller: Some(InterruptControllerState {
                opaque: is_opaque.then(|| [1].as_slice().into()),
                ..InterruptControllerState::default()
            }),
            ..BoardState::default()
        }
    }

    #[test]
    fn a_state_of_another_hypervisor_is_refused() {
        BoardState::default().check_hypervisor().unwrap();
        state(system::HAS_OPAQUE_INTERRUPT_STATE)
            .check_hypervisor()
            .unwrap();
        let other = state(!system::HAS_OPAQUE_INTERRUPT_STATE);
        let error = other.check_hypervisor().unwrap_err();
        assert_eq!(error.code(), ErrorCode::StateNotRestorable);
        assert!(error.to_string().contains("requires a host with"));
    }
}
