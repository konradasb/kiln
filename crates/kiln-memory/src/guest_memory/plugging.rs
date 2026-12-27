//! Memory hotplug: RAM that is added and removed while the guest runs.

use super::GuestMemory;
use crate::host_range::HostRange;
use crate::plugged_blocks::PluggedBlocks;
use crate::{MemoryError, PluggableRange, Plugged, RamRange};

impl GuestMemory {
    /// Plugs a range of blocks, which devices can access from then on. The content is undefined.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the range does not consist of hotplug blocks.
    pub fn plug(&self, range: RamRange) -> Result<(), MemoryError> {
        self.set_plugged(range, true)
    }

    /// Unplugs blocks, and returns their memory to the host. A concurrent access by a device is
    /// harmless.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the range does not consist of hotplug blocks.
    pub fn unplug(&self, range: RamRange) -> Result<(), MemoryError> {
        self.set_plugged(range, false)?;
        self.access_any(range.start, range.size, |region, offset| {
            region.mapping.forget(offset, range.size.as_usize())
        })
    }

    /// Returns the hotplug range, if there is one.
    #[must_use]
    pub fn pluggable(&self) -> Option<PluggableRange> {
        self.shared.regions.iter().find_map(|region| {
            let range = region.range;
            let block_size = region.plugged.as_ref()?.block_size();
            Some(PluggableRange { range, block_size })
        })
    }

    /// Returns whether all blocks of a range are plugged.
    ///
    /// # Errors
    ///
    /// Fails if the range does not consist of hotplug blocks.
    pub fn plugged(&self, range: RamRange) -> Result<Plugged, MemoryError> {
        self.access_any(range.start, range.size, |region, offset| {
            region.plugged.as_ref()?.state_of(offset, range.size)
        })
    }

    /// Returns all plugged blocks in ascending address order.
    pub fn plugged_blocks(&self) -> impl Iterator<Item = RamRange> {
        let regions = self.shared.regions.iter();
        regions.flat_map(|region| {
            let blocks = region.plugged.iter().flat_map(PluggedBlocks::there);
            blocks.filter_map(|(offset, size)| {
                let start = region.range.start.checked_add(offset)?;
                Some(RamRange { start, size })
            })
        })
    }

    /// Returns all present ranges in ascending address order.
    pub fn usable_ranges(&self) -> impl Iterator<Item = RamRange> {
        self.boot_ranges().chain(self.plugged_blocks())
    }

    /// Returns the location of a range, whether it is plugged or not. This is for changes of the
    /// mapping, and not for access.
    pub(crate) fn mapped_range(&self, range: RamRange) -> Result<HostRange<'_>, MemoryError> {
        self.access_any(range.start, range.size, |region, offset| {
            HostRange::new(&region.mapping, offset, range.size)
        })
    }

    /// Records that blocks are plugged or unplugged.
    fn set_plugged(&self, range: RamRange, is_there: bool) -> Result<(), MemoryError> {
        self.access_any(range.start, range.size, |region, offset| {
            let blocks = region.plugged.as_ref()?;
            blocks.set_all(offset, range.size, is_there)
        })
    }
}

#[cfg(test)]
mod tests {
    use kiln_units::{ByteSize, GuestAddress};

    use super::*;
    use crate::{Backing, pluggable_range, x86_64_layout};

    #[test]
    fn only_plugged_blocks_are_ram() {
        let boot = x86_64_layout(ByteSize::from_mib(2));
        let more = pluggable_range(&boot, ByteSize::from_mib(8), ByteSize::from_mib(2)).unwrap();
        let memory = GuestMemory::with_pluggable(&boot, Some(more), Backing::Private).unwrap();
        assert!(memory.boot_ranges().eq(boot));
        assert_eq!(memory.pluggable(), Some(more));
        let block = |index: u32| RamRange {
            start: more
                .range
                .start
                .checked_add(ByteSize::from_mib(2 * index))
                .unwrap(),
            size: more.block_size,
        };
        let read = |address: GuestAddress| memory.read::<u32>(address).ok();
        let second = block(1).start;
        assert_eq!(read(second), None);
        assert!(memory.write(second, &7_u32).is_err());
        assert!(memory.host_range(second, ByteSize::ZERO).is_err());

        memory.plug(block(1)).unwrap();
        assert_eq!(read(second), Some(0));
        memory.write(second, &7_u32).unwrap();
        assert!(memory.host_range(second, ByteSize::ZERO).is_ok());
        assert_eq!(read(block(2).start), None);
        assert!(memory.plugged_blocks().eq([block(1)]));
        assert!(memory.usable_ranges().eq([boot_range(&memory), block(1)]));
        assert_eq!(memory.plugged(block(1)).unwrap(), Plugged::Entirely);
        memory.unplug(block(1)).unwrap();
        assert_eq!(read(second), None);
        memory.plug(block(1)).unwrap();
        assert_eq!(read(second), Some(0));

        // Boot memory cannot be unplugged, and there is nothing after the end.
        assert!(memory.unplug(boot_range(&memory)).is_err());
        assert!(memory.plug(block(1024)).is_err());
        assert_eq!(read(GuestAddress::new(0)), Some(0));
    }

    fn boot_range(memory: &GuestMemory) -> RamRange {
        memory.boot_ranges().next().unwrap()
    }
}
