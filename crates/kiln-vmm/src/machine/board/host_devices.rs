//! The PCI devices of the host that the guest uses with its own drivers.
//!
//! These devices have no virtio transport. They continue to access the guest memory while the vCPUs
//! are paused, so a machine with such a device has no snapshots and no forks.

use std::os::fd::AsFd;
use std::sync::Arc;

use kiln_bus::BusRange;
use kiln_hypervisor::HypervisorError;
use kiln_passthrough::{
    AttachedDevice, BarSpace, DmaMemoryController, DmaSpace, GuestSide, HostFunction,
    PassedThroughFunction, PassthroughError, PeerMemoryController,
};
use kiln_pci::{BarWidth, Slot};
use kiln_units::PciAddress;
use kiln_vfio_files::HostDeviceFiles;

use super::Board;
use crate::machine::MachineError;

/// The PCI devices of the host on a board.
#[derive(Debug)]
pub(super) struct HostDevices {
    /// The memory that the devices can access.
    memory: Arc<DmaSpace>,
    /// The free addresses for their registers.
    addresses: BarSpace,
    /// The devices, in the order of the spec.
    connected: Vec<ConnectedDevice>,
}

/// A device in a slot.
#[derive(Debug)]
struct ConnectedDevice {
    /// The slot.
    slot: Slot,
    /// The address on the host.
    address: PciAddress,
    /// The function on the PCI bus of the guest. It is dropped before the device.
    function: Arc<PassedThroughFunction>,
    /// The device on the host.
    device: AttachedDevice,
}

/// A device that the kernel has given to the VM, but that is in no slot.
#[derive(Debug)]
#[must_use = "the VM keeps the device until it is released"]
pub(in crate::machine) struct SlotlessDevice {
    /// The address on the host.
    address: PciAddress,
    /// The device on the host.
    device: AttachedDevice,
}

impl HostDevices {
    /// Returns the state of a board without such devices.
    /// `large_bars` are the addresses above the RAM.
    pub(super) fn new(memory: DmaSpace, large_bars: Option<BusRange>) -> Self {
        Self {
            memory: Arc::new(memory),
            addresses: BarSpace::new(Slot::BEHIND_FIRST_BARS, large_bars),
            connected: Vec::new(),
        }
    }

    /// Stops all devices, and ends their access to the guest memory.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses an operation.
    pub(super) fn stop(&self) -> Result<(), PassthroughError> {
        for device in &self.connected {
            device.function.stop();
        }
        self.memory.revoke()
    }
}

impl Board {
    /// Connects a device of the host to the guest, in the next free slot. The device can access the
    /// guest memory after [`Self::grant_memory`].
    ///
    /// # Errors
    ///
    /// Fails if there is no free slot, if the device cannot be passed through, or if the host
    /// refuses an operation.
    pub(in crate::machine) fn add_host_device(
        &mut self,
        files: HostDeviceFiles,
    ) -> Result<(), MachineError> {
        let device = self.take_host_device(files)?;
        self.place_host_device(device).map(drop)
    }

    /// Takes control of a device of the host. If the other devices have access to the guest memory,
    /// this one gets it too, while the guest may run. The kernel then pins all pages of the guest,
    /// unless there is another device.
    ///
    /// # Errors
    ///
    /// Fails without any change if the device cannot be passed through, or if the process may not
    /// lock as much memory.
    pub(in crate::machine) fn take_host_device(
        &self,
        files: HostDeviceFiles,
    ) -> Result<SlotlessDevice, MachineError> {
        let address = files.address;
        let device = self.host_devices.memory.attach(files)?;
        if let Err(error) = self.use_with_hypervisor(&device) {
            self.host_devices.memory.detach(device);
            return Err(error.into());
        }
        Ok(SlotlessDevice { address, device })
    }

    /// Tells the hypervisor that the VM uses a device. The hypervisor accepts each file only once.
    fn use_with_hypervisor(&self, device: &AttachedDevice) -> Result<(), HypervisorError> {
        if self.host_devices.memory.shares_file(device) {
            return Ok(());
        }
        let controller = self.vm.host_device_controller();
        let controller = controller.ok_or(HypervisorError::MissingCapability {
            capability: "devices of the host",
        })?;
        controller.use_host_device(device.as_fd())
    }

    /// Returns a device to the host. The guest can run in the meantime. After the last device, the
    /// host can use the memory of the guest again.
    pub(in crate::machine) fn release_host_device(&self, device: SlotlessDevice) {
        let SlotlessDevice { address, device } = device;
        let is_shared = self.host_devices.memory.shares_file(&device);
        let controller = self.vm.host_device_controller().filter(|_| !is_shared);
        let released = controller.map(|controller| controller.release_host_device(device.as_fd()));
        if let Some(Err(error)) = released {
            log::warn!("the PCI device {address} remains in use until the VM ends: {error}");
        }
        self.host_devices.memory.detach(device);
    }

    /// Puts a device into the next free slot.
    ///
    /// # Errors
    ///
    /// Fails if there is no free slot, or if the device cannot be passed through. The device is
    /// then returned to the host.
    pub(super) fn place_host_device(
        &mut self,
        device: SlotlessDevice,
    ) -> Result<Slot, MachineError> {
        let slot = match self.take_slot() {
            Ok(slot) => slot,
            Err(error) => {
                self.release_host_device(device);
                return Err(error);
            }
        };
        let host = device.device.function.clone();
        match self.connect_host_function(device.address, host, slot) {
            Ok(function) => {
                let SlotlessDevice { address, device } = device;
                self.host_devices.connected.push(ConnectedDevice {
                    slot,
                    address,
                    function,
                    device,
                });
                Ok(slot)
            }
            Err(error) => {
                self.free_slot(slot);
                self.release_host_device(device);
                Err(error)
            }
        }
    }

    /// Takes a device out of its slot, and stops it. The vCPUs must be paused.
    pub(super) fn displace_host_device(&mut self, index: usize) -> Option<(Slot, SlotlessDevice)> {
        let HostDevices {
            addresses,
            connected,
            ..
        } = &mut self.host_devices;
        if index >= connected.len() {
            return None;
        }
        let ConnectedDevice {
            slot,
            address,
            function,
            device,
        } = connected.remove(index);
        function.stop();
        self.pci.remove(slot);
        function.release_addresses(addresses);
        Some((slot, SlotlessDevice { address, device }))
    }

    /// Returns the slots of the devices, in the order of the spec.
    pub(super) fn slots_of_host_devices(&self) -> impl DoubleEndedIterator<Item = Slot> {
        self.host_devices.connected.iter().map(|device| device.slot)
    }

    /// Gives the devices of the host access to the guest memory. All pages of the guest must have
    /// their final place, so the boot files must already be loaded.
    ///
    /// # Errors
    ///
    /// Fails if the process may not lock as much memory.
    pub(in crate::machine) fn grant_memory(&self) -> Result<(), MachineError> {
        Ok(self.host_devices.memory.grant()?)
    }

    /// Returns the controller for memory hotplug, which includes the devices of the host.
    pub(in crate::machine) fn memory_controller(&self) -> Arc<DmaMemoryController> {
        Arc::new(DmaMemoryController::new(
            self.memory().clone(),
            self.vm.clone(),
            self.host_devices.memory.clone(),
        ))
    }

    /// Puts the devices of the host into their initial state for a new guest, after
    /// [`HostDevices::stop`].
    pub(super) fn reset_host_devices(&mut self) -> Result<(), MachineError> {
        for index in 0..self.host_devices.connected.len() {
            let HostDevices {
                addresses,
                connected,
                ..
            } = &mut self.host_devices;
            let Some(device) = connected.get(index) else {
                break;
            };
            self.pci.remove(device.slot);
            device.function.release_addresses(addresses);
            let (address, slot) = (device.address, device.slot);
            let host = device.device.function.clone();
            let function = self.connect_host_function(address, host, slot)?;
            if let Some(device) = self.host_devices.connected.get_mut(index) {
                device.function = function;
            }
        }
        Ok(())
    }

    /// Puts a function of the host into a slot.
    fn connect_host_function(
        &mut self,
        address: PciAddress,
        host: Arc<dyn HostFunction>,
        slot: Slot,
    ) -> Result<Arc<PassedThroughFunction>, MachineError> {
        // With firmware, the virtio devices have 32-bit BARs. A device of the host still gets
        // 64-bit BARs if the VM has a window for them.
        let bar_width = match self.large_bar_window() {
            Some(_) => BarWidth::Bits64,
            None => self.host.bar_width,
        };
        let guest = GuestSide {
            memory: Arc::new(PeerMemoryController::new(
                self.vm.clone(),
                Arc::clone(&self.host_devices.memory),
            )),
            interrupts: Arc::clone(&self.host.interrupts),
            bar_width,
            pin: self.platform.pin_connection(slot),
        };
        let addresses = &mut self.host_devices.addresses;
        let function = PassedThroughFunction::new(address, host, slot, &guest, addresses)?;
        let function = Arc::new(function);
        self.pci.insert(slot, function.clone())?;
        Ok(function)
    }
}
