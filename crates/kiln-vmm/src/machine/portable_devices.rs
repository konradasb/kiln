//! The platform devices that work alike on all architectures.
//!
//! Each architecture places them at its own addresses and connects them to its own interrupt
//! controller. Everything afterwards is the same: access, state and reset.

use std::sync::Arc;

use kiln_devices::{
    PanicDevice, ProcessorController, ProcessorControllerState, Serial, SerialState,
    SlotController, SlotControllerState,
};

use super::large_bar_window::LargeBarWindow;

/// The devices.
pub(super) struct PortableDevices {
    /// The pvpanic device, which records a panic of the guest kernel.
    pub(super) panic_device: Arc<PanicDevice>,
    /// The hotplug registers of the PCI slots, if the machine supports hotplug of devices.
    pub(super) slot_controller: Option<Arc<SlotController>>,
    /// The hotplug registers of the vCPUs, if their number can change.
    pub(super) processor_controller: Option<Arc<ProcessorController>>,
    /// The serial port, after it has been added.
    pub(super) serial: Option<Arc<Serial>>,
    /// The addresses for large BARs of PCI devices of the host, if the machine has any. The state
    /// of the board includes them.
    pub(super) large_bar_window: Option<LargeBarWindow>,
}

impl PortableDevices {
    /// Returns whether the guest kernel has panicked since the boot.
    pub(super) fn has_panicked(&self) -> bool {
        self.panic_device.has_panicked()
    }

    /// Returns the state of the serial port.
    pub(super) fn serial_state(&self) -> SerialState {
        let serial = self.serial.as_ref();
        serial.map_or_else(SerialState::default, |serial| serial.state())
    }

    /// Returns the state of the hotplug registers of the PCI slots.
    pub(super) fn slot_state(&self) -> Option<SlotControllerState> {
        let controller = self.slot_controller.as_ref()?;
        Some(controller.saved_state())
    }

    /// Returns the state of the hotplug registers of the vCPUs.
    pub(super) fn processor_state(&self) -> Option<ProcessorControllerState> {
        let controller = self.processor_controller.as_ref()?;
        Some(controller.saved_state())
    }

    /// Raises the pending interrupts again after a restore of the vCPUs.
    pub(super) fn interrupt_again(&self) {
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

    /// Resets the devices for a new guest, except the hotplug registers of the vCPUs. The number of
    /// vCPUs can still change until the next boot, which resets these registers.
    pub(super) fn reset(&self) {
        self.panic_device.reset();
        if let Some(serial) = &self.serial {
            serial.reset();
        }
        if let Some(controller) = &self.slot_controller {
            controller.reset();
        }
    }
}
