//! The memory that the guest can access, with the owners of its mappings.
//!
//! The framework has only one function each to map and to unmap a range. It does not say which
//! ranges exist, and unmaps ranges that do not. This module therefore keeps the list.
#![expect(unsafe_code, reason = "the framework receives memory as raw addresses")]

use std::io;
use std::sync::Arc;

use kiln_hypervisor::HypervisorError;
use kiln_memory::{AttachedFile, DeviceMemory, FileAccess, GuestMemory, RamRange};
use kiln_units::GuestAddress;

use crate::framework::{GuestAccess, VirtualMachine};

/// The owner of the memory of a range, which must exist as long as the range is mapped.
#[derive(Debug)]
enum Owner {
    /// Guest memory that contains the range.
    Memory(GuestMemory),
    /// An attached file.
    File {
        /// The file, which only keeps its mapping alive.
        _file: AttachedFile,
    },
    /// Registers of a host device.
    Device {
        /// The registers, which only keep their mapping alive.
        _memory: Arc<DeviceMemory>,
    },
}

/// A range of the guest address space.
#[derive(Debug)]
struct Mapping {
    /// The guest addresses.
    range: RamRange,
    /// The access of the guest.
    access: GuestAccess,
    /// The owner of the memory.
    owner: Owner,
}

/// All ranges of a VM.
#[derive(Debug, Default)]
pub(crate) struct GuestMappings {
    /// The ranges, which do not overlap.
    mappings: Vec<Mapping>,
    /// The number of changes so far.
    generation: u64,
}

impl GuestMappings {
    /// Adds a range of guest memory.
    pub(crate) fn add(
        &mut self,
        vm: &VirtualMachine,
        memory: &GuestMemory,
        range: RamRange,
        access: GuestAccess,
    ) -> Result<(), HypervisorError> {
        let host = memory.host_range(range.start, range.size)?;
        let owner = Owner::Memory(memory.clone());
        self.insert(vm, host.as_ptr(), range, access, owner)
    }

    /// Adds an attached file.
    pub(crate) fn add_file(
        &mut self,
        vm: &VirtualMachine,
        file: &AttachedFile,
    ) -> Result<(), HypervisorError> {
        let access = match file.access() {
            FileAccess::ReadOnly => GuestAccess::ReadOnly,
            FileAccess::ReadWrite => GuestAccess::ReadWrite,
        };
        let host = file.host_range()?;
        let owner = Owner::File {
            _file: file.clone(),
        };
        self.insert(vm, host.as_ptr(), file.range(), access, owner)
    }

    /// Adds registers of a host device.
    pub(crate) fn add_device(
        &mut self,
        vm: &VirtualMachine,
        start: GuestAddress,
        memory: &Arc<DeviceMemory>,
    ) -> Result<(), HypervisorError> {
        let range = RamRange {
            start,
            size: memory.size(),
        };
        let owner = Owner::Device {
            _memory: Arc::clone(memory),
        };
        self.insert(vm, memory.as_ptr(), range, GuestAccess::ReadWrite, owner)
    }

    /// Adds a range. `host` is its start in the memory that `owner` keeps mapped.
    fn insert(
        &mut self,
        vm: &VirtualMachine,
        host: *const u8,
        range: RamRange,
        access: GuestAccess,
        owner: Owner,
    ) -> Result<(), HypervisorError> {
        if self
            .mappings
            .iter()
            .any(|other| overlap(other.range, range))
        {
            return Err(HypervisorError::Refused {
                action: "add memory",
                source: io::ErrorKind::AlreadyExists.into(),
            });
        }
        // SAFETY: the address and the size are from a `HostRange` or a `DeviceMemory`. They
        // therefore describe a mapping to which Kiln never creates references. `owner` keeps it
        // alive, and stays in `self.mappings` until the range is unmapped. `Machine` keeps the list
        // until the VM no longer exists.
        unsafe { vm.map(host, range.start, range.size, access) }?;
        self.mappings.push(Mapping {
            range,
            access,
            owner,
        });
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }

    /// Removes the range that starts at this address.
    pub(crate) fn remove(
        &mut self,
        vm: &VirtualMachine,
        start: GuestAddress,
    ) -> Result<(), HypervisorError> {
        let mut mappings = self.mappings.iter().enumerate();
        let Some((index, mapping)) = mappings.find(|(_, other)| other.range.start == start) else {
            return Err(HypervisorError::Refused {
                action: "remove memory",
                source: io::ErrorKind::NotFound.into(),
            });
        };
        // After an error, the guest can still access the memory, so the owner must remain.
        vm.unmap(mapping.range.start, mapping.range.size)?;
        self.mappings.swap_remove(index);
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }

    /// Unmaps all guest memory and maps it again, which discards the page tables of the guest. A
    /// copy-on-write copy otherwise has to protect each page in them: for 1.5 GiB that a guest has
    /// written, it took 139 ms instead of 36 ms.
    pub(crate) fn map_again(&mut self, vm: &VirtualMachine) -> Result<(), HypervisorError> {
        for mapping in &self.mappings {
            let Owner::Memory(memory) = &mapping.owner else {
                continue;
            };
            let RamRange { start, size } = mapping.range;
            let host = memory.host_range(start, size)?;
            vm.unmap(start, size)?;
            // SAFETY: `insert` has mapped the same range of the same memory, for the reasons there.
            unsafe { vm.map(host.as_ptr(), start, size, mapping.access) }?;
        }
        Ok(())
    }

    /// Returns the access of the guest to an address, or `None` if it has no memory there.
    pub(crate) fn access_at(&self, address: u64) -> Option<GuestAccess> {
        let mut mappings = self.mappings.iter();
        let mapping = mappings.find(|mapping| {
            let offset = address.checked_sub(mapping.range.start.as_u64());
            offset.is_some_and(|offset| offset < mapping.range.size.as_u64())
        });
        mapping.map(|mapping| mapping.access)
    }

    /// Returns a number that differs after each change of the ranges.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}

/// Returns whether two ranges have a common address.
fn overlap(first: RamRange, second: RamRange) -> bool {
    let distance = first.start.as_u64().abs_diff(second.start.as_u64());
    let lower = if first.start <= second.start {
        first
    } else {
        second
    };
    distance < lower.size.as_u64()
}

#[cfg(test)]
mod tests {
    use kiln_units::ByteSize;

    use super::*;

    #[test]
    fn adjacent_ranges_do_not_overlap() {
        let range = |start, kib| RamRange {
            start: GuestAddress::new(start),
            size: ByteSize::from_kib(kib),
        };
        assert!(!overlap(range(0x1000, 4), range(0x2000, 4)));
        assert!(!overlap(range(0x2000, 4), range(0x1000, 4)));
        assert!(overlap(range(0x1000, 8), range(0x2000, 4)));
        assert!(overlap(range(0x2000, 4), range(0x1000, 8)));
        assert!(overlap(range(0x1000, 4), range(0x1000, 4)));
    }
}
