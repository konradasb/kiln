//! The highest address of a guest.
//!
//! The processor cannot map memory above its physical address size. KVM accepts such memory on
//! x86-64, and the guest then fails without an error message. Kiln therefore checks the end of the
//! memory, including hotplug memory and the images of pmem devices, before the VM starts, and again
//! when a pmem device is added.

use kiln_hypervisor::Hypervisor;
use kiln_memory::GuestMemory;
use kiln_spec::VmSpec;

use super::MachineError;
use super::architecture::{GuestProcessors, guest_address_bits};
use super::provisions::Groundwork;

/// The smallest physical address size of a processor that Kiln supports, and of a CPU profile.
const SMALLEST_ADDRESS_BITS: u32 = 36;

/// The physical address size of a guest.
#[derive(Clone, Copy, Debug)]
pub(super) struct AddressLimit {
    /// The size in bits.
    bits: u32,
}

impl AddressLimit {
    /// Returns the limit of a guest with this spec and this memory. Only reads the description of
    /// the host if the memory can exceed the smallest address size, because each VM creation runs
    /// this function.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses to describe the CPU.
    pub(super) fn of_guest(
        spec: &VmSpec,
        memory: &GuestMemory,
        groundwork: &mut Groundwork,
    ) -> Result<Self, MachineError> {
        let smallest = Self {
            bits: SMALLEST_ADDRESS_BITS,
        };
        // The sizes of the images are not known yet.
        if spec.pmem.is_empty() && smallest.check(memory).is_ok() {
            return Ok(smallest);
        }
        let bits = guest_address_bits(&spec.cpu, groundwork)?;
        Ok(Self { bits })
    }

    /// Returns the limit of a guest with these processors. A confined thread cannot query it.
    pub(super) fn of_processors(processors: &GuestProcessors, hypervisor: &dyn Hypervisor) -> Self {
        let bits = processors.address_bits(hypervisor);
        Self { bits }
    }

    /// Checks that the guest can address all RAM, hotplug memory and images of pmem devices.
    ///
    /// # Errors
    ///
    /// Fails if it cannot.
    pub(super) fn check(self, memory: &GuestMemory) -> Result<(), MachineError> {
        let pluggable = memory.pluggable().map(|pluggable| pluggable.range);
        let files = memory.attached_files().into_iter().map(|file| file.range());
        let ranges = memory.boot_ranges().chain(pluggable).chain(files);
        let mut ends = ranges.map(|range| range.start.as_u64().checked_add(range.size.as_u64()));
        if ends.all(|end| end.is_some_and(|end| self.contains_all_below(end))) {
            return Ok(());
        }
        Err(MachineError::AddressesTooShort { bits: self.bits })
    }

    /// Returns whether the guest can use all addresses below this one.
    fn contains_all_below(self, end: u64) -> bool {
        1_u64
            .checked_shl(self.bits)
            .is_none_or(|limit| end <= limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_can_end_at_the_limit_but_not_behind_it() {
        let limit = AddressLimit { bits: 39 };
        assert!(limit.contains_all_below(4 << 30));
        assert!(limit.contains_all_below(512 << 30));
        assert!(!limit.contains_all_below((512 << 30) + 1));
        assert!(AddressLimit { bits: 64 }.contains_all_below(u64::MAX));
    }
}
