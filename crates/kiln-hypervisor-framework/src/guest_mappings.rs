//! The memory that the guest can access, with the owners of its mappings.
//!
//! The framework has only one function each to map and to unmap a range. It does not say which
//! ranges exist, and unmaps ranges that do not. This module therefore keeps the list.
#![expect(unsafe_code, reason = "the framework receives memory as raw addresses")]

use std::io;
use std::ops::Range;
use std::sync::Arc;

use kiln_hypervisor::HypervisorError;
use kiln_memory::{AttachedFile, DeviceMemory, FileAccess, GuestMemory, RamRange, WrittenRange};
use kiln_units::{ByteSize, GuestAddress};

use crate::framework::{GuestAccess, VirtualMachine, refused};
use crate::write_log::{PAGE, WriteLog, page_at};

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
    /// The access of the guest, regardless of the record of its writes.
    access: GuestAccess,
    /// The owner of the memory.
    owner: Owner,
    /// The record of the writes of the guest. Without it, the guest can write all pages that
    /// `access` permits.
    log: Option<WriteLog>,
    /// Whether the guest lacks the range because the framework has refused to map it again.
    is_missing: bool,
}

impl Mapping {
    /// Returns whether the guest can write to this range, and the range is RAM. Files and devices
    /// have no record.
    fn is_recordable(&self) -> bool {
        matches!(self.owner, Owner::Memory(_)) && self.access == GuestAccess::ReadWrite
    }

    /// Returns the access of the guest directly after the range is mapped.
    fn access_when_mapped(&self) -> GuestAccess {
        if self.log.is_some() {
            GuestAccess::ReadOnly
        } else {
            self.access
        }
    }

    /// Maps guest memory again that is missing.
    fn map_if_missing(&mut self, vm: &VirtualMachine) -> Result<(), HypervisorError> {
        let Owner::Memory(memory) = &self.owner else {
            return Ok(());
        };
        if !self.is_missing {
            return Ok(());
        }
        let RamRange { start, size } = self.range;
        let host = memory.host_range(start, size)?;
        // SAFETY: `GuestMappings::insert` has mapped the same range of the same memory, for the
        // reasons there.
        unsafe { vm.map(host.as_ptr(), start, size, self.access_when_mapped()) }?;
        self.is_missing = false;
        Ok(())
    }

    /// Returns the offset of an address in the range.
    fn offset_of(&self, address: u64) -> Option<u64> {
        let offset = address.checked_sub(self.range.start.as_u64())?;
        (offset < self.range.size.as_u64()).then_some(offset)
    }

    /// Changes the access of the guest to some pages.
    fn protect(
        &self,
        vm: &VirtualMachine,
        pages: &Range<u64>,
        access: GuestAccess,
    ) -> Result<(), HypervisorError> {
        let start = pages.start.saturating_mul(PAGE.as_u64());
        let end = pages.end.saturating_mul(PAGE.as_u64());
        let size = end.min(self.range.size.as_u64()).saturating_sub(start);
        let address = GuestAddress::new(self.range.start.as_u64().saturating_add(start));
        vm.protect(address, ByteSize::from_bytes(size), access)
    }
}

/// All ranges of a VM.
#[derive(Debug, Default)]
pub(crate) struct GuestMappings {
    /// The ranges, which do not overlap.
    mappings: Vec<Mapping>,
    /// The number of changes so far, with those of the access to a recorded page. A vCPU whose
    /// write fails after another vCPU has received the access repeats it, however often this
    /// happens.
    generation: u64,
    /// Whether the writes of the guest are recorded.
    is_recording: bool,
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
        let mut mapping = Mapping {
            range,
            access,
            owner,
            log: None,
            is_missing: false,
        };
        // Another vCPU can write to the range as soon as it is mapped.
        if self.is_recording && mapping.is_recordable() {
            mapping.log = Some(WriteLog::new(range.size));
        }
        // SAFETY: the address and the size are from a `HostRange` or a `DeviceMemory`. They
        // therefore describe a mapping to which Kiln never creates references. `owner` keeps it
        // alive, and stays in `self.mappings` until the range is unmapped. `Machine` keeps the list
        // until the VM no longer exists.
        unsafe { vm.map(host, range.start, range.size, mapping.access_when_mapped()) }?;
        self.mappings.push(mapping);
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
    ///
    /// After an error, the guest can lack a range. [`Self::map_missing`] maps it at the next access
    /// of the guest.
    pub(crate) fn map_again(&mut self, vm: &VirtualMachine) -> Result<(), HypervisorError> {
        for mapping in &mut self.mappings {
            if !matches!(mapping.owner, Owner::Memory(_)) {
                continue;
            }
            vm.unmap(mapping.range.start, mapping.range.size)?;
            mapping.is_missing = true;
            if let Some(log) = &mut mapping.log {
                log.protected();
            }
            mapping.map_if_missing(vm)?;
        }
        Ok(())
    }

    /// Returns whether the guest lacks the memory at this address since an error of
    /// [`Self::map_again`].
    pub(crate) fn is_missing(&self, address: GuestAddress) -> bool {
        let mut mappings = self.mappings.iter();
        mappings.any(|mapping| mapping.is_missing && mapping.offset_of(address.as_u64()).is_some())
    }

    /// Maps the memory that the guest lacks since an error of [`Self::map_again`].
    pub(crate) fn map_missing(&mut self, vm: &VirtualMachine) -> Result<(), HypervisorError> {
        let mut mappings = self.mappings.iter_mut();
        mappings.try_for_each(|mapping| mapping.map_if_missing(vm))?;
        // Another vCPU can have missed the same memory, and must repeat its access.
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }

    /// Starts to record the writes of the guest, with an empty record. After an error, some ranges
    /// can lack a record. The next call adds it.
    pub(crate) fn track_written_pages(
        &mut self,
        vm: &VirtualMachine,
    ) -> Result<(), HypervisorError> {
        if self.is_recording {
            self.take_written_pages(vm)?;
        }
        // The framework cannot change the access to memory that is not mapped.
        self.map_missing(vm)?;
        self.is_recording = true;
        for mapping in &mut self.mappings {
            if mapping.is_recordable() && mapping.log.is_none() {
                let RamRange { start, size } = mapping.range;
                vm.protect(start, size, GuestAccess::ReadOnly)?;
                mapping.log = Some(WriteLog::new(size));
            }
        }
        Ok(())
    }

    /// Ends the record, and allows the guest all writes. After an error, the record continues, so
    /// that the guest can still write to the pages that it cannot write yet.
    pub(crate) fn stop_tracking_written_pages(
        &mut self,
        vm: &VirtualMachine,
    ) -> Result<(), HypervisorError> {
        self.map_missing(vm)?;
        // The guest can write to all pages again, so a vCPU must repeat a write that has failed.
        self.generation = self.generation.wrapping_add(1);
        for mapping in &mut self.mappings {
            if mapping.log.is_some() {
                let RamRange { start, size } = mapping.range;
                vm.protect(start, size, mapping.access)?;
                mapping.log = None;
            }
        }
        self.is_recording = false;
        Ok(())
    }

    /// Returns the pages that the guest has written since the last call.
    pub(crate) fn take_written_pages(
        &mut self,
        vm: &VirtualMachine,
    ) -> Result<Vec<WrittenRange>, HypervisorError> {
        if !self.is_recording {
            return Err(refused("list written pages", "they are not recorded"));
        }
        let mut written = Vec::new();
        for mapping in &mut self.mappings {
            let Some((pages, writable)) = mapping.log.as_mut().map(WriteLog::take) else {
                continue;
            };
            for range in &writable {
                mapping.protect(vm, range, GuestAccess::ReadOnly)?;
            }
            written.push(WrittenRange {
                range: mapping.range,
                pages,
            });
        }
        Ok(written)
    }

    /// Returns whether a write to this address requires a call of [`Self::record_write`].
    pub(crate) fn needs_record(&self, address: GuestAddress) -> bool {
        self.unrecorded_page(address).is_some()
    }

    /// Records a write of the guest, and allows further writes to the page. Returns false if the
    /// guest can write the page already, or if the writes to this address are not recorded.
    pub(crate) fn record_write(
        &mut self,
        vm: &VirtualMachine,
        address: GuestAddress,
    ) -> Result<bool, HypervisorError> {
        let Some((index, page)) = self.unrecorded_page(address) else {
            return Ok(false);
        };
        let Some(mapping) = self.mappings.get_mut(index) else {
            return Ok(false);
        };
        mapping.protect(vm, &(page..page.saturating_add(1)), mapping.access)?;
        if let Some(log) = &mut mapping.log {
            log.record(page);
        }
        self.generation = self.generation.wrapping_add(1);
        Ok(true)
    }

    /// Returns the index of the range with this address and the page there, if the guest cannot
    /// write the page because the writes are recorded.
    fn unrecorded_page(&self, address: GuestAddress) -> Option<(usize, u64)> {
        if !self.is_recording {
            return None;
        }
        let mut mappings = self.mappings.iter().enumerate();
        let (index, page, log) = mappings.find_map(|(index, mapping)| {
            let page = page_at(mapping.offset_of(address.as_u64())?);
            Some((index, page, mapping.log.as_ref()?))
        })?;
        (!log.is_writable(page)).then_some((index, page))
    }

    /// Returns the access of the guest to an address, or `None` if it has no memory there.
    pub(crate) fn access_at(&self, address: u64) -> Option<GuestAccess> {
        let mut mappings = self.mappings.iter();
        let mapping = mappings.find(|mapping| mapping.offset_of(address).is_some());
        mapping.map(|mapping| mapping.access)
    }

    /// Returns a number that differs after each change of the ranges, or of the access to a page.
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
    use kiln_memory::Backing;
    use kiln_units::ByteSize;

    use super::*;
    use crate::only_vm;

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

    #[test]
    #[ignore = "needs Hypervisor.framework"]
    fn a_second_start_completes_a_record_whose_start_has_failed() {
        let _only = only_vm();
        let vm = VirtualMachine::create(36).unwrap();
        let ranges = [0x4000_0000, 0x5000_0000].map(|start| RamRange {
            start: GuestAddress::new(start),
            size: ByteSize::from_kib(64),
        });
        let memory = GuestMemory::new(&ranges, Backing::Private).unwrap();
        let mut mappings = GuestMappings::default();
        let access = GuestAccess::ReadWrite;
        for range in ranges {
            mappings.add(&vm, &memory, range, access).unwrap();
        }
        // The framework cannot protect a range that is not mapped.
        let last = ranges[1];
        vm.unmap(last.start, last.size).unwrap();
        mappings.track_written_pages(&vm).unwrap_err();
        let host = memory.host_range(last.start, last.size).unwrap();
        // SAFETY: `memory` exists until the VM no longer exists.
        unsafe { vm.map(host.as_ptr(), last.start, last.size, access) }.unwrap();
        mappings.track_written_pages(&vm).unwrap();
        assert_eq!(mappings.take_written_pages(&vm).unwrap().len(), 2);
        vm.destroy().unwrap();
    }

    #[test]
    #[ignore = "needs Hypervisor.framework"]
    fn memory_that_the_framework_did_not_map_again_is_mapped_later() {
        let _only = only_vm();
        let vm = VirtualMachine::create(36).unwrap();
        let ranges = [0x4000_0000, 0x5000_0000].map(|start| RamRange {
            start: GuestAddress::new(start),
            size: ByteSize::from_kib(64),
        });
        let memory = GuestMemory::new(&ranges, Backing::Private).unwrap();
        let mut mappings = GuestMappings::default();
        for range in ranges {
            let access = GuestAccess::ReadWrite;
            mappings.add(&vm, &memory, range, access).unwrap();
        }
        mappings.track_written_pages(&vm).unwrap();
        mappings.map_again(&vm.without_maps()).unwrap_err();
        let missing = ranges.map(|range| mappings.is_missing(range.start));
        assert_eq!(missing, [true, false]);
        // The record continues.
        assert_eq!(mappings.take_written_pages(&vm).unwrap().len(), 2);
        mappings.map_missing(&vm.without_maps()).unwrap_err();
        assert!(mappings.is_missing(ranges[0].start));

        mappings.map_missing(&vm).unwrap();
        assert!(!mappings.is_missing(ranges[0].start));
        // The framework changes only the access to memory that is mapped.
        assert!(mappings.record_write(&vm, ranges[0].start).unwrap());
        mappings.map_again(&vm.without_maps()).unwrap_err();
        mappings.stop_tracking_written_pages(&vm).unwrap();
        assert!(!mappings.is_missing(ranges[0].start));
        vm.destroy().unwrap();
    }

    #[test]
    #[ignore = "needs Hypervisor.framework"]
    fn a_record_continues_if_its_end_has_failed() {
        let _only = only_vm();
        let vm = VirtualMachine::create(36).unwrap();
        let range = RamRange {
            start: GuestAddress::new(0x4000_0000),
            size: ByteSize::from_kib(64),
        };
        let memory = GuestMemory::new(&[range], Backing::Private).unwrap();
        let mut mappings = GuestMappings::default();
        let access = GuestAccess::ReadWrite;
        mappings.add(&vm, &memory, range, access).unwrap();
        mappings.track_written_pages(&vm).unwrap();
        // The framework cannot change the access to a range that is not mapped.
        vm.unmap(range.start, range.size).unwrap();
        mappings.stop_tracking_written_pages(&vm).unwrap_err();
        // The guest cannot write to the page yet, so its next write must not end the VM.
        assert!(mappings.needs_record(range.start));
        mappings.map_again(&vm).unwrap();
        assert!(mappings.record_write(&vm, range.start).unwrap());
        mappings.stop_tracking_written_pages(&vm).unwrap();
        assert!(!mappings.needs_record(range.start));
        vm.destroy().unwrap();
    }
}
