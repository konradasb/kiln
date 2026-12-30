//! The memory slots of a VM.
//!
//! KVM identifies each range of guest memory by a slot number, and can add or remove only complete
//! slots. Each range that can be plugged at run time is therefore a separate slot.

use std::io;
use std::sync::Arc;

use kiln_hypervisor::HypervisorError;
use kiln_memory::{AttachedFile, DeviceMemory, FileAccess, GuestMemory, RamRange, WrittenRange};
use kiln_units::{ByteSize, GuestAddress};
use kvm_bindings::{KVM_MEM_LOG_DIRTY_PAGES, KVM_MEM_READONLY, kvm_userspace_memory_region};
use kvm_ioctls::VmFd;

use super::refused;

/// The access of the guest to a slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SlotAccess {
    /// Reads and writes: the slot is RAM.
    ReadWrite,
    /// Reads and writes of a file or of a host device. The writes are not recorded, because a
    /// snapshot contains neither.
    File,
    /// Only reads. Writes are forwarded to a device.
    ReadOnly,
}

/// Whether KVM records the pages of RAM that the guest writes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Tracking {
    /// KVM does not record writes.
    #[default]
    Off,
    /// KVM records writes.
    On,
}

/// A range of guest memory. The slot keeps its mapping alive.
#[derive(Debug)]
struct Slot {
    /// The address range in the guest.
    range: RamRange,
    /// The access of the guest.
    access: SlotAccess,
    /// The address in the VM process.
    host_address: u64,
    /// The owner of the mapping.
    _owner: SlotOwner,
}

/// The owner of the mapping of a slot, which must exist as long as the slot.
#[derive(Debug)]
#[expect(dead_code, reason = "the values only keep the mapping alive")]
enum SlotOwner {
    /// Guest memory that contains the range.
    Memory(GuestMemory),
    /// An attached file.
    File(AttachedFile),
    /// Registers of a host device.
    Device(Arc<DeviceMemory>),
}

/// All memory slots of a VM.
#[derive(Debug, Default)]
pub(super) struct MemorySlots {
    /// The slots by slot number. Removed slots leave a free number.
    slots: Vec<Option<Slot>>,
    /// Whether writes are recorded. This also applies to slots that are added later.
    tracking: Tracking,
}

impl MemorySlots {
    /// Adds a memory range to the guest.
    pub(super) fn add(
        &mut self,
        vm: &VmFd,
        memory: &GuestMemory,
        range: RamRange,
        access: SlotAccess,
    ) -> Result<(), HypervisorError> {
        let host = memory.host_range(range.start, range.size)?;
        let owner = SlotOwner::Memory(memory.clone());
        self.insert(vm, host.as_ptr(), range, access, owner)
    }

    /// Adds an attached file to the guest.
    pub(super) fn add_file(
        &mut self,
        vm: &VmFd,
        file: &AttachedFile,
    ) -> Result<(), HypervisorError> {
        let access = match file.access() {
            FileAccess::ReadOnly => SlotAccess::ReadOnly,
            FileAccess::ReadWrite => SlotAccess::File,
        };
        let host = file.host_range()?;
        let owner = SlotOwner::File(file.clone());
        self.insert(vm, host.as_ptr(), file.range(), access, owner)
    }

    /// Adds registers of a host device to the guest.
    pub(super) fn add_device(
        &mut self,
        vm: &VmFd,
        start: GuestAddress,
        memory: &Arc<DeviceMemory>,
    ) -> Result<(), HypervisorError> {
        let range = RamRange {
            start,
            size: memory.size(),
        };
        let owner = SlotOwner::Device(Arc::clone(memory));
        self.insert(vm, memory.as_ptr(), range, SlotAccess::File, owner)
    }

    /// Adds a slot. `host` is the start of the range in the mapping that `owner` keeps alive.
    fn insert(
        &mut self,
        vm: &VmFd,
        host: *const u8,
        range: RamRange,
        access: SlotAccess,
        owner: SlotOwner,
    ) -> Result<(), HypervisorError> {
        let host_address = u64::try_from(host.expose_provenance())
            .map_err(|_| HypervisorError::TooManyMemoryRanges)?;
        let free = self.slots.iter().position(Option::is_none);
        let index = free.unwrap_or(self.slots.len());
        let number = u32::try_from(index).map_err(|_| HypervisorError::TooManyMemoryRanges)?;
        let slot = Slot {
            range,
            access,
            host_address,
            _owner: owner,
        };
        self.set_region(vm, number, &slot, range.size)
            .map_err(refused("add memory"))?;
        match self.slots.get_mut(index) {
            Some(free) => *free = Some(slot),
            None => self.slots.push(Some(slot)),
        }
        Ok(())
    }

    /// Removes the memory range that starts at this address.
    pub(super) fn remove(&mut self, vm: &VmFd, start: GuestAddress) -> Result<(), HypervisorError> {
        let action = "remove memory";
        let mut numbered = (0..).zip(&self.slots);
        let found = numbered.find_map(|(number, slot)| {
            let slot = slot.as_ref().filter(|slot| slot.range.start == start)?;
            Some((number, slot))
        });
        let Some((number, slot)) = found else {
            return Err(HypervisorError::Refused {
                action,
                source: io::ErrorKind::NotFound.into(),
            });
        };
        // A size of 0 removes the slot from KVM. After an error, KVM still uses the memory, so the
        // mapping must remain.
        self.set_region(vm, number, slot, ByteSize::ZERO)
            .map_err(refused(action))?;
        let index = usize::try_from(number).ok();
        if let Some(place) = index.and_then(|index| self.slots.get_mut(index)) {
            *place = None;
        }
        Ok(())
    }

    /// Starts recording the pages of RAM that the guest writes.
    pub(super) fn track_written_pages(&mut self, vm: &VmFd) -> Result<(), HypervisorError> {
        self.set_tracking(vm, Tracking::On)
    }

    /// Stops the recording, and discards the recorded pages.
    pub(super) fn stop_tracking_written_pages(&mut self, vm: &VmFd) -> Result<(), HypervisorError> {
        self.set_tracking(vm, Tracking::Off)
    }

    /// Enables or disables the recording for all slots.
    fn set_tracking(&mut self, vm: &VmFd, tracking: Tracking) -> Result<(), HypervisorError> {
        self.tracking = tracking;
        for (number, slot) in self.ram() {
            self.set_region(vm, number, slot, slot.range.size)
                .map_err(refused("track written pages"))?;
        }
        Ok(())
    }

    /// Returns the pages that the guest has written since the previous call.
    pub(super) fn take_written_pages(
        &self,
        vm: &VmFd,
    ) -> Result<Vec<WrittenRange>, HypervisorError> {
        self.ram()
            .map(|(number, slot)| {
                let pages = vm
                    .get_dirty_log(number, slot.range.size.as_usize())
                    .map_err(refused("list written pages"))?;
                Ok(WrittenRange {
                    range: slot.range,
                    pages,
                })
            })
            .collect()
    }

    /// Returns the RAM slots with their numbers.
    fn ram(&self) -> impl Iterator<Item = (u32, &Slot)> {
        let numbered = (0..).zip(&self.slots);
        numbered.filter_map(|(number, slot)| {
            let slot = slot.as_ref()?;
            (slot.access == SlotAccess::ReadWrite).then_some((number, slot))
        })
    }

    /// Registers a slot with KVM, or changes its flags. A size of 0 removes the slot.
    #[expect(unsafe_code, reason = "KVM receives the memory as a raw address")]
    fn set_region(
        &self,
        vm: &VmFd,
        number: u32,
        slot: &Slot,
        size: ByteSize,
    ) -> Result<(), kvm_ioctls::Error> {
        let flags = match (slot.access, self.tracking) {
            (SlotAccess::ReadOnly, _) => KVM_MEM_READONLY,
            (SlotAccess::File, _) | (SlotAccess::ReadWrite, Tracking::Off) => 0,
            (SlotAccess::ReadWrite, Tracking::On) => KVM_MEM_LOG_DIRTY_PAGES,
        };
        let region = kvm_userspace_memory_region {
            slot: number,
            flags,
            guest_phys_addr: slot.range.start.as_u64(),
            memory_size: size.as_u64(),
            userspace_addr: slot.host_address,
        };
        // SAFETY: the address and size are from a `HostRange` or a `DeviceMemory`, or the size
        // is 0. They therefore describe a mapping to which Kiln never creates references. The slot
        // keeps the mapping alive. `add` stores the slot in `self.slots`, where it remains until
        // KVM has removed it or the VM no longer exists.
        unsafe { vm.set_user_memory_region(region) }
    }
}
