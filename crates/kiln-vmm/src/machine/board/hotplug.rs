//! Hotplug of virtio devices and of PCI devices of the host.
//!
//! The VMM adds a device to a free slot, and the guest is notified. To remove a device, the VMM
//! requests its slot from the guest. The device disappears only after the driver has released it.
//!
//! All methods that change a slot require paused vCPUs. The guest therefore never sees a device
//! that is only partly connected, and cannot access a device during its removal.

use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_devices::{EjectObserver, SlotController};
use kiln_pci::Slot;
use kiln_virtio::{Device, PausingTransport, PciTransportState};

use super::Board;
use super::host_devices::SlotlessDevice;
use crate::MachineEvent;
use crate::events::EventSender;
use crate::machine::MachineError;

/// The time limit for all devices that are removed together to complete the requests in flight. A
/// driver that has released its device has none, but a guest can also eject a busy device.
const REMOVAL_DEADLINE: Duration = Duration::from_millis(100);

/// A device in a slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SlotDevice {
    /// The virtio device at this position in the order of the spec.
    Virtio(usize),
    /// The PCI device of the host with this index.
    Host(usize),
}

impl EjectObserver for EventSender {
    fn device_ejected(&self) {
        self.send(MachineEvent::DeviceEjected);
    }
}

impl Board {
    /// Adds a device to a free slot, and notifies the guest. `position` is the position of the
    /// device in the order of the spec. The caller must register the doorbells before the guest
    /// runs or soon afterwards.
    ///
    /// # Errors
    ///
    /// Fails without any change if the board does not support hotplug, if there is no free slot, or
    /// if the host is out of file descriptors.
    pub(in crate::machine) fn plug(
        &mut self,
        position: usize,
        device: Arc<dyn Device>,
    ) -> Result<(), MachineError> {
        let controller = Arc::clone(self.slot_controller()?);
        let slot = self.take_slot()?;
        let state = PciTransportState::new(&*device);
        let resting = self
            .connect(slot, device, &state)
            .inspect_err(|_| self.free_slot(slot))?;
        let position = position.min(self.transports.len());
        self.transports
            .insert(position, (slot, resting.transport.resume()));
        controller.report_insertion(slot.number());
        Ok(())
    }

    /// Adds a device of the host to a free slot, and notifies the guest.
    ///
    /// # Errors
    ///
    /// Fails if the board does not support hotplug, if there is no free slot, or if the device
    /// cannot be passed through. The device is then returned to the host.
    pub(in crate::machine) fn plug_host_device(
        &mut self,
        device: SlotlessDevice,
    ) -> Result<(), MachineError> {
        let controller = Arc::clone(self.slot_controller()?);
        let slot = self.place_host_device(device)?;
        controller.report_insertion(slot.number());
        Ok(())
    }

    /// Returns the number of virtio devices.
    pub(in crate::machine) fn virtio_count(&self) -> usize {
        self.transports.len()
    }

    /// Requests the guest to release a device. A repeated request notifies the guest again.
    ///
    /// # Errors
    ///
    /// Fails if the board does not support hotplug.
    pub(in crate::machine) fn request_removal(
        &self,
        device: SlotDevice,
    ) -> Result<(), MachineError> {
        let controller = self.slot_controller()?;
        if let Some(slot) = self.slot_of(device) {
            controller.request_removal(slot.number());
        }
        Ok(())
    }

    /// Returns the devices that the guest has ejected since the last call. They can be removed in
    /// this order.
    pub(in crate::machine) fn take_ejected(&self) -> Vec<SlotDevice> {
        let ejected = self.platform.portable.slot_controller.as_ref();
        let ejected = ejected.map(|controller| controller.take_ejected());
        self.devices_in(|slot| ejected.is_some_and(|slots| slots.contains(slot.number())))
    }

    /// Keeps ejected devices for a later call of [`Self::take_ejected`], also in snapshots.
    pub(in crate::machine) fn defer_ejected(&self, devices: &[SlotDevice]) {
        if let Some(controller) = self.platform.portable.slot_controller.as_ref() {
            let slots = devices.iter().filter_map(|device| self.slot_of(*device));
            controller.defer_ejected(slots.map(Slot::number));
        }
    }

    /// Returns the devices that the guest has ejected or is to release. They can be removed in this
    /// order.
    pub(in crate::machine) fn leaving(&self) -> Vec<SlotDevice> {
        let leaving = self.platform.portable.slot_controller.as_ref();
        let leaving = leaving.map(|controller| controller.leaving());
        self.devices_in(|slot| leaving.is_some_and(|slots| slots.contains(slot.number())))
    }

    /// Removes a device of the host, and frees its slot. The caller must return the device to the
    /// host.
    pub(in crate::machine) fn unplug_host_device(
        &mut self,
        index: usize,
    ) -> Option<SlotlessDevice> {
        let (slot, device) = self.displace_host_device(index)?;
        self.vacate(slot);
        Some(device)
    }

    /// Requests all virtio devices among `devices` to complete their requests, and returns the
    /// deadline for [`Self::unplug`]. The caller must call that method for each of them.
    ///
    /// The devices share one deadline, because the VM is paused and cannot be controlled
    /// meanwhile.
    pub(in crate::machine) fn begin_unplug(&self, devices: &[SlotDevice]) -> Instant {
        for device in devices {
            if let SlotDevice::Virtio(position) = device
                && let Some((_, transport)) = self.transports.get(*position)
            {
                // `unplug` either removes the device or cancels the pause.
                drop(transport.pause());
            }
        }
        Instant::now() + REMOVAL_DEADLINE
    }

    /// Removes a virtio device, and frees its slot.
    ///
    /// # Errors
    ///
    /// Fails if requests of the device remain in flight at the deadline. The device then stays
    /// until the next reset, and [`Self::leaving`] contains it.
    pub(in crate::machine) fn unplug(
        &mut self,
        position: usize,
        deadline: Instant,
    ) -> Result<(), MachineError> {
        let Some((slot, transport)) = self.transports.get(position) else {
            return Ok(());
        };
        let slot = *slot;
        let left = deadline.saturating_duration_since(Instant::now());
        let paused = transport.pause().wait(left);
        let paused = paused.map_err(|pausing: PausingTransport| {
            drop(pausing.cancel());
            if let Some(controller) = self.platform.portable.slot_controller.as_ref() {
                controller.keep_leaving(slot.number());
            }
            MachineError::DeviceStuck {
                slot: slot.number(),
                device: None,
            }
        })?;
        self.pci.remove(slot);
        self.transports.remove(position);
        // This also removes the doorbells.
        drop(paused.into_device());
        self.vacate(slot);
        Ok(())
    }

    /// Makes the slot of a removed device available again.
    fn vacate(&mut self, slot: Slot) {
        if let Some(controller) = self.platform.portable.slot_controller.as_ref() {
            controller.forget(slot.number());
        }
        self.free_slot(slot);
    }

    /// Takes the lowest free slot.
    pub(super) fn take_slot(&mut self) -> Result<Slot, MachineError> {
        self.free_slots.pop().ok_or_else(too_many_devices)
    }

    /// Checks that there is a free slot.
    pub(in crate::machine) fn check_free_slot(&self) -> Result<(), MachineError> {
        let free = self.free_slots.last();
        free.map(drop).ok_or_else(too_many_devices)
    }

    /// Returns a slot to the free ones, which are in descending order.
    pub(super) fn free_slot(&mut self, slot: Slot) {
        let position = self.free_slots.partition_point(|free| *free > slot);
        self.free_slots.insert(position, slot);
    }

    /// Returns the devices in some slots, with the last ones first. The caller can remove the
    /// devices in this order without a change of the remaining positions.
    fn devices_in(&self, is_wanted: impl Fn(Slot) -> bool) -> Vec<SlotDevice> {
        let transports = self.transports.iter().map(|(slot, _)| *slot).enumerate();
        let transports = transports.map(|(position, slot)| (SlotDevice::Virtio(position), slot));
        let hosts = self.slots_of_host_devices().enumerate();
        let hosts = hosts.map(|(index, slot)| (SlotDevice::Host(index), slot));
        let devices: Vec<_> = transports.chain(hosts).collect();
        let wanted = devices
            .into_iter()
            .rev()
            .filter(|(_, slot)| is_wanted(*slot));
        wanted.map(|(device, _)| device).collect()
    }

    /// Returns the slot of a device, if the device exists.
    fn slot_of(&self, device: SlotDevice) -> Option<Slot> {
        match device {
            SlotDevice::Virtio(position) => self.transports.get(position).map(|(slot, _)| *slot),
            SlotDevice::Host(index) => self.slots_of_host_devices().nth(index),
        }
    }

    /// Returns the position of the virtio device in a slot, in the order of the spec.
    pub(in crate::machine) fn position_in_slot(&self, slot: u8) -> Option<usize> {
        let mut transports = self.transports.iter();
        transports.position(|(other, _)| other.number() == slot)
    }

    /// Returns the hotplug registers.
    fn slot_controller(&self) -> Result<&Arc<SlotController>, MachineError> {
        self.platform
            .portable
            .slot_controller
            .as_ref()
            .ok_or(MachineError::NotHotpluggable)
    }
}

/// Returns the error for a device without a free slot.
fn too_many_devices() -> MachineError {
    MachineError::TooManyDevices {
        limit: Slot::all().count(),
    }
}
