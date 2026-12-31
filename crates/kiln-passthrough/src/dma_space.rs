//! The memory that the devices of a VM can access.
//!
//! A device accesses memory by the addresses of the guest. The IOMMU of the host translates them,
//! and refuses all others. The kernel pins the pages of the guest for this, so the host cannot
//! allocate them at their first use, and cannot take them back.
//!
//! The devices have no access during a reboot. Kiln returns the memory of the previous guest to
//! the host then, and the next guest gets other pages.

mod peer_registers;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_hypervisor::{HypervisorError, PluggableMemoryController};
use kiln_memory::{GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress, PciAddress};
use kiln_vfio_files::HostDeviceFiles;

pub use peer_registers::PeerMemoryController;

use peer_registers::PeerRegisters;

use crate::requests::dma;
use crate::vfio_function::Sharing;
use crate::{PassthroughError, VfioFunction};

/// The guest memory, as the devices of a VM access it.
#[derive(Debug)]
pub struct DmaSpace {
    /// The guest memory.
    memory: GuestMemory,
    /// The state.
    state: Mutex<State>,
}

/// The state of the address space.
#[derive(Debug, Default)]
struct State {
    /// The interface of the kernel, while the VM has a device.
    kernel: Option<KernelSpace>,
    /// Whether the devices have access to the guest memory.
    is_granted: bool,
    /// The sizes of the hotplug blocks that the devices may access, by their starts.
    ///
    /// The device for memory hotplug has a thread of its own, and [`GuestMemory`] still lists a
    /// block during its removal. A device that is attached at this time must not get access to the
    /// block, because nothing would end the access.
    blocks: BTreeMap<GuestAddress, ByteSize>,
    /// The sizes of the accessible ranges, by their starts.
    mapped: BTreeMap<GuestAddress, ByteSize>,
    /// The registers that the guest accesses directly, by their guest addresses.
    registers: BTreeMap<GuestAddress, PeerRegisters>,
}

/// The address space of the devices in the kernel.
#[derive(Debug)]
enum KernelSpace {
    /// An address space of an iommufd.
    Iommufd {
        /// `/dev/iommu`.
        iommufd: Arc<File>,
        /// The ID of the address space.
        space: u32,
        /// The number of devices.
        devices: usize,
    },
    /// A container.
    Container {
        /// `/dev/vfio/vfio`.
        container: Arc<File>,
        /// The numbers of devices in each group, by the number of the group.
        groups: BTreeMap<u32, usize>,
    },
}

/// A device that can access the guest memory.
#[derive(Debug)]
pub struct AttachedDevice {
    /// The device.
    pub function: Arc<VfioFunction>,
    /// The file with which KVM identifies the device or its group.
    file: Arc<File>,
    /// The number of the group, with the older interface.
    group: Option<u32>,
}

/// Plugs memory for the vCPUs and for the devices, or for neither.
#[derive(Debug)]
pub struct DmaMemoryController {
    /// The guest memory.
    memory: GuestMemory,
    /// Plugs memory for the vCPUs.
    vcpus: Arc<dyn PluggableMemoryController>,
    /// Plugs memory for the devices, which is a [`DmaSpace`] except in tests.
    devices: Arc<dyn PluggableMemoryController>,
}

impl AsFd for AttachedDevice {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

/// Returns a function that creates the error for a refused request.
fn refused(
    address: PciAddress,
    action: &'static str,
) -> impl FnOnce(io::Error) -> PassthroughError {
    move |source| PassthroughError::Refused {
        address,
        action,
        source,
    }
}

impl DmaSpace {
    /// Returns the space of a VM without devices.
    #[must_use]
    pub fn new(memory: GuestMemory) -> Self {
        let blocks = memory.plugged_blocks();
        let state = State {
            blocks: blocks.map(|block| (block.start, block.size)).collect(),
            ..State::default()
        };
        Self {
            memory,
            state: Mutex::new(state),
        }
    }

    /// Locks the state. The lock cannot be poisoned, because no code panics while it holds the
    /// lock.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a device to the space. If the access has been granted, the first device pins all of the
    /// guest memory.
    ///
    /// # Errors
    ///
    /// Fails without any change if the kernel refuses, which is the case if this process may not
    /// lock as much memory.
    pub fn attach(&self, files: HostDeviceFiles) -> Result<AttachedDevice, PassthroughError> {
        let HostDeviceFiles {
            address,
            device: file,
            memory,
            group,
        } = files;
        let mut state = self.state();
        let device = match group {
            None => {
                state.enter_iommufd(address, memory, &file)?;
                Arc::clone(&file)
            }
            Some(number) => Arc::new(state.enter_container(address, memory, &file, number)?),
        };
        let sharing = match group {
            Some(_) => Sharing::Mappings,
            None => Sharing::Buffers,
        };
        let mapped = if state.is_granted {
            self.map_all(&mut state)
        } else {
            Ok(())
        };
        let function = mapped.and_then(|()| VfioFunction::new(address, device, sharing));
        match function {
            Ok(function) => {
                state.map_registers();
                Ok(AttachedDevice {
                    function: Arc::new(function),
                    file,
                    group,
                })
            }
            // The device has been closed, together with the last reference to its file.
            Err(error) => {
                state.leave(&file, group);
                Err(error)
            }
        }
    }

    /// Removes a device from the space. The caller must have stopped the device. The last device
    /// releases the memory of the guest.
    pub fn detach(&self, device: AttachedDevice) {
        let AttachedDevice {
            function,
            file,
            group,
        } = device;
        // The kernel refuses the removal of a group with an open device.
        drop(function);
        self.state().leave(&file, group);
    }

    /// Returns whether another device of the VM has the same file as this one. With the older
    /// interface, all devices of an IOMMU group have the file of the group.
    #[must_use]
    pub fn shares_file(&self, device: &AttachedDevice) -> bool {
        self.state().shares_group(device.group)
    }

    /// Gives the devices access to the guest memory, unless they have it already. From now on, the
    /// host must not replace pages of the guest.
    ///
    /// # Errors
    ///
    /// Fails if the kernel refuses, which is the case if this process may not lock as much memory.
    pub fn grant(&self) -> Result<(), PassthroughError> {
        let mut state = self.state();
        if state.is_granted {
            return Ok(());
        }
        self.map_all(&mut state)?;
        state.is_granted = true;
        Ok(())
    }

    /// Ends the access of the devices to the guest memory until the next [`Self::grant`]. The
    /// caller must have stopped the devices.
    ///
    /// # Errors
    ///
    /// Fails if the kernel refuses.
    pub fn revoke(&self) -> Result<(), PassthroughError> {
        let mut state = self.state();
        state.is_granted = false;
        while let Some((start, _)) = state.mapped.first_key_value() {
            let start = *start;
            state.unmap(start)?;
        }
        Ok(())
    }

    /// Gives the devices access to all of the guest memory, if there are any devices.
    fn map_all(&self, state: &mut State) -> Result<(), PassthroughError> {
        for range in self.ranges(state) {
            state.map(&self.memory, range)?;
        }
        Ok(())
    }

    /// Returns the ranges that the devices may access.
    fn ranges(&self, state: &State) -> Vec<RamRange> {
        let blocks = state.blocks.iter();
        let blocks = blocks.map(|(&start, &size)| RamRange { start, size });
        self.memory.boot_ranges().chain(blocks).collect()
    }
}

impl State {
    /// Adds a device to the address space of an iommufd, which the first device creates.
    fn enter_iommufd(
        &mut self,
        address: PciAddress,
        iommufd: Arc<File>,
        device: &File,
    ) -> Result<(), PassthroughError> {
        let (iommufd, space, devices) = match &self.kernel {
            None => {
                let space = dma::allocate_space(&iommufd);
                let space = space.map_err(refused(address, "create the address space"))?;
                (iommufd, space, 0)
            }
            Some(KernelSpace::Iommufd {
                iommufd,
                space,
                devices,
            }) => (Arc::clone(iommufd), *space, *devices),
            Some(KernelSpace::Container { .. }) => {
                return Err(PassthroughError::OtherInterface { address });
            }
        };
        dma::bind(device, &iommufd).map_err(|source| match source.kind() {
            // Linux reports an open device as an invalid argument. The request itself is valid.
            ErrorKind::InvalidInput | ErrorKind::ResourceBusy => {
                PassthroughError::InUse { address }
            }
            _ => refused(address, "take control")(source),
        })?;
        dma::enter_space(device, space).map_err(refused(address, "set the address space"))?;
        self.kernel = Some(KernelSpace::Iommufd {
            iommufd,
            space,
            devices: devices.saturating_add(1),
        });
        Ok(())
    }

    /// Adds the group of a device to the container, and opens the device.
    fn enter_container(
        &mut self,
        address: PciAddress,
        container: Arc<File>,
        group: &File,
        number: u32,
    ) -> Result<File, PassthroughError> {
        let is_viable = dma::is_group_viable(group);
        if !is_viable.map_err(refused(address, "read the group"))? {
            let group = number;
            return Err(PassthroughError::GroupInUse { address, group });
        }
        if self.kernel.is_none() {
            dma::add_group(group, &container).map_err(refused(address, "use the group"))?;
            dma::select_iommu(&container).map_err(refused(address, "use the IOMMU"))?;
            self.kernel = Some(KernelSpace::Container {
                container,
                groups: BTreeMap::from([(number, 0)]),
            });
        }
        let Some(KernelSpace::Container { container, groups }) = &mut self.kernel else {
            return Err(PassthroughError::OtherInterface { address });
        };
        if !groups.contains_key(&number) {
            dma::add_group(group, container).map_err(refused(address, "use the group"))?;
        }
        let devices = groups.entry(number).or_default();
        *devices = devices.saturating_add(1);
        let device = dma::open_device(group, &address.to_string());
        let device = device.map_err(refused(address, "take control"));
        device.inspect_err(|_| self.leave(group, Some(number)))
    }

    /// Returns whether the VM has several devices of a group.
    fn shares_group(&self, group: Option<u32>) -> bool {
        match (&self.kernel, group) {
            (Some(KernelSpace::Container { groups, .. }), Some(number)) => {
                groups.get(&number).is_some_and(|devices| *devices > 1)
            }
            _ => false,
        }
    }

    /// Removes a device, which must be closed. `file` is that of the device or of its group, and
    /// `group` is the number of the group.
    fn leave(&mut self, file: &File, group: Option<u32>) {
        let is_last = match (&mut self.kernel, group) {
            (Some(KernelSpace::Iommufd { devices, .. }), _) => {
                *devices = devices.saturating_sub(1);
                *devices == 0
            }
            (Some(KernelSpace::Container { groups, .. }), Some(number)) => {
                let devices = groups.entry(number).or_default();
                *devices = devices.saturating_sub(1);
                if *devices == 0 {
                    groups.remove(&number);
                    if let Err(error) = dma::remove_group(file) {
                        log::warn!("cannot release IOMMU group {number}: {error}");
                    }
                }
                groups.is_empty()
            }
            _ => false,
        };
        if is_last {
            // The kernel removes all mappings with the last file.
            self.kernel = None;
            self.mapped.clear();
        }
    }

    /// Gives the devices access to a range of guest memory, if there are any devices and they do
    /// not have it yet.
    fn map(&mut self, memory: &GuestMemory, range: RamRange) -> Result<(), PassthroughError> {
        let Some(kernel) = &self.kernel else {
            return Ok(());
        };
        if self.mapped.contains_key(&range.start) {
            return Ok(());
        }
        let host = memory.host_range(range.start, range.size);
        let host = host.map_err(|error| PassthroughError::Memory {
            source: io::Error::other(error),
        })?;
        let result = match kernel {
            KernelSpace::Iommufd { iommufd, space, .. } => {
                dma::map_in_space(iommufd, *space, range.start, &host)
            }
            KernelSpace::Container { container, .. } => dma::map(container, range.start, &host),
        };
        result.map_err(|source| match source.raw_os_error() {
            Some(libc::ENOMEM) => PassthroughError::LockLimit { size: range.size },
            _ => PassthroughError::Memory { source },
        })?;
        self.mapped.insert(range.start, range.size);
        Ok(())
    }

    /// Ends the access of the devices to a range that was mapped at this address, if there is one.
    fn unmap(&mut self, start: GuestAddress) -> Result<(), PassthroughError> {
        let (Some(size), Some(kernel)) = (self.mapped.get(&start), &self.kernel) else {
            return Ok(());
        };
        let result = kernel.unmap(start, *size);
        result.map_err(|source| PassthroughError::Memory { source })?;
        self.mapped.remove(&start);
        Ok(())
    }
}

impl KernelSpace {
    /// Returns the number of devices.
    fn devices(&self) -> usize {
        match self {
            Self::Iommufd { devices, .. } => *devices,
            Self::Container { groups, .. } => groups.values().sum(),
        }
    }

    /// Ends the access of the devices to a mapped range.
    fn unmap(&self, start: GuestAddress, size: ByteSize) -> io::Result<()> {
        let size = size.as_u64();
        match self {
            Self::Iommufd { iommufd, space, .. } => {
                dma::unmap_in_space(iommufd, *space, start, size)
            }
            Self::Container { container, .. } => dma::unmap(container, start, size),
        }
    }
}

impl PluggableMemoryController for DmaSpace {
    /// Gives the devices access to the range, now or with the access to the other guest memory.
    fn plug_memory(&self, memory: &GuestMemory, range: RamRange) -> Result<(), HypervisorError> {
        let mut state = self.state();
        if state.is_granted {
            let mapped = state.map(memory, range);
            mapped.map_err(|error| HypervisorError::Refused {
                action: "make memory accessible to PCI devices",
                source: io::Error::other(error),
            })?;
        }
        state.blocks.insert(range.start, range.size);
        Ok(())
    }

    /// Ends the access of the devices to the range, also for devices that are attached later.
    fn unplug_memory(&self, range: RamRange) -> Result<(), HypervisorError> {
        let mut state = self.state();
        let unmapped = state.unmap(range.start);
        unmapped.map_err(|error| HypervisorError::Refused {
            action: "end the access of PCI devices to memory",
            source: io::Error::other(error),
        })?;
        state.blocks.remove(&range.start);
        Ok(())
    }
}

impl DmaMemoryController {
    /// Returns a controller for a VM with this memory.
    #[must_use]
    pub fn new(
        memory: GuestMemory,
        vcpus: Arc<dyn PluggableMemoryController>,
        devices: Arc<dyn PluggableMemoryController>,
    ) -> Self {
        Self {
            memory,
            vcpus,
            devices,
        }
    }
}

impl PluggableMemoryController for DmaMemoryController {
    fn plug_memory(&self, memory: &GuestMemory, range: RamRange) -> Result<(), HypervisorError> {
        self.vcpus.plug_memory(memory, range)?;
        let plugged = self.devices.plug_memory(memory, range);
        plugged.map_err(|error| error_after(self.vcpus.unplug_memory(range), error))
    }

    fn unplug_memory(&self, range: RamRange) -> Result<(), HypervisorError> {
        // The devices lose their access first, because the host may only take back pages that no
        // device can write to.
        self.devices.unplug_memory(range)?;
        let unplugged = self.vcpus.unplug_memory(range);
        unplugged.map_err(|error| error_after(self.devices.plug_memory(&self.memory, range), error))
    }
}

/// Returns the error for a change that failed with `source`, after an attempt to undo its first
/// half.
fn error_after(undone: Result<(), HypervisorError>, source: HypervisorError) -> HypervisorError {
    match undone {
        Ok(()) => source,
        Err(refusal) => HypervisorError::MemoryNotRestored {
            source: Box::new(source),
            refusal: Box::new(refusal),
        },
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
