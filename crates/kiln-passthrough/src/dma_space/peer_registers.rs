//! The access of devices to the registers of each other, without the memory of the guest between
//! them.
//!
//! A network card can write into the memory of a GPU, for example. The guest gives it the address
//! of the registers on its bus, so the IOMMU has to translate this address like one of the memory.

use std::io;
use std::sync::Arc;

use kiln_hypervisor::{DeviceMemoryController, HypervisorError};
use kiln_memory::DeviceMemory;
use kiln_units::GuestAddress;

use super::{DmaSpace, KernelSpace, State};
use crate::requests::dma;

/// Maps registers for the vCPUs and for the other devices.
#[derive(Debug)]
pub struct PeerMemoryController {
    /// Maps registers for the vCPUs.
    vcpus: Arc<dyn DeviceMemoryController>,
    /// Maps registers for the devices.
    devices: Arc<DmaSpace>,
}

/// Registers that the guest accesses directly.
#[derive(Debug)]
pub(super) struct PeerRegisters {
    /// The registers.
    memory: Arc<DeviceMemory>,
    /// Whether the devices have access.
    is_mapped: bool,
}

impl PeerMemoryController {
    /// Returns a controller for a VM with this space.
    #[must_use]
    pub fn new(vcpus: Arc<dyn DeviceMemoryController>, devices: Arc<DmaSpace>) -> Self {
        Self { vcpus, devices }
    }
}

impl DeviceMemoryController for PeerMemoryController {
    fn add_device_memory(
        &self,
        start: GuestAddress,
        memory: &Arc<DeviceMemory>,
    ) -> Result<(), HypervisorError> {
        self.vcpus.add_device_memory(start, memory)?;
        let mut state = self.devices.state();
        let registers = PeerRegisters {
            memory: Arc::clone(memory),
            is_mapped: false,
        };
        state.registers.insert(start, registers);
        state.map_registers();
        Ok(())
    }

    fn remove_device_memory(&self, start: GuestAddress) -> Result<(), HypervisorError> {
        self.devices.state().remove_registers(start);
        self.vcpus.remove_device_memory(start)
    }
}

impl State {
    /// Gives the devices access to the registers of each other. This has no purpose for a single
    /// device.
    pub(super) fn map_registers(&mut self) {
        let Some(kernel) = self.kernel.as_ref().filter(|kernel| kernel.devices() > 1) else {
            return;
        };
        let registers = self.registers.iter_mut();
        for (start, registers) in registers.filter(|(_, registers)| !registers.is_mapped) {
            match kernel.map_registers(*start, &registers.memory) {
                Ok(()) => registers.is_mapped = true,
                // Drivers use this access only if they find it to work, or have other means.
                Err(error) => {
                    log::info!("other devices cannot access the registers at {start}: {error}");
                }
            }
        }
    }

    /// Ends the access of the devices to registers.
    fn remove_registers(&mut self, start: GuestAddress) {
        let removed = self.registers.remove(&start);
        let removed = removed.filter(|registers| registers.is_mapped);
        let (Some(registers), Some(kernel)) = (removed, &self.kernel) else {
            return;
        };
        if let Err(error) = kernel.unmap(start, registers.memory.size()) {
            log::error!("other devices can still access the registers at {start}: {error}");
        }
    }
}

impl KernelSpace {
    /// Gives the devices access to registers.
    fn map_registers(&self, start: GuestAddress, registers: &DeviceMemory) -> io::Result<()> {
        match self {
            Self::Iommufd { iommufd, space, .. } => {
                let buffer = registers.buffer().ok_or(io::ErrorKind::Unsupported)?;
                let length = registers.size().as_u64();
                dma::map_buffer_in_space(iommufd, *space, start, buffer, length)
            }
            Self::Container { container, .. } => dma::map_registers(container, start, registers),
        }
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use std::fs::File;
    use std::os::fd::AsFd;
    use std::sync::Mutex;

    use kiln_memory::{Backing, GuestMemory, RamRange};
    use kiln_units::ByteSize;
    use rustix::fs::{MemfdFlags, memfd_create};

    use super::*;

    /// The guest addresses that are mapped for the vCPUs.
    #[derive(Debug, Default)]
    struct Vcpus(Mutex<Vec<GuestAddress>>);

    impl DeviceMemoryController for Vcpus {
        fn add_device_memory(
            &self,
            start: GuestAddress,
            _memory: &Arc<DeviceMemory>,
        ) -> Result<(), HypervisorError> {
            self.0.lock().unwrap().push(start);
            Ok(())
        }

        fn remove_device_memory(&self, start: GuestAddress) -> Result<(), HypervisorError> {
            self.0.lock().unwrap().retain(|mapped| *mapped != start);
            Ok(())
        }
    }

    #[test]
    fn registers_are_remembered_for_later_devices() {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_mib(16),
        };
        let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
        let devices = Arc::new(DmaSpace::new(memory));
        let vcpus = Arc::new(Vcpus::default());
        let controller = PeerMemoryController::new(vcpus.clone(), Arc::clone(&devices));
        let file = File::from(memfd_create("registers", MemfdFlags::empty()).unwrap());
        file.set_len(4096).unwrap();
        let registers = DeviceMemory::map(file.as_fd(), 0, ByteSize::from_bytes(4096)).unwrap();
        let start = GuestAddress::new(0xc200_0000);
        controller
            .add_device_memory(start, &Arc::new(registers))
            .unwrap();
        assert_eq!(*vcpus.0.lock().unwrap(), [start]);
        // Without a second device, nothing is mapped for devices.
        assert!(!devices.state().registers[&start].is_mapped);
        controller.remove_device_memory(start).unwrap();
        assert!(vcpus.0.lock().unwrap().is_empty());
        assert!(devices.state().registers.is_empty());
    }
}
