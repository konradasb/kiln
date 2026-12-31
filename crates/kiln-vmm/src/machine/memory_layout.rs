//! The address ranges of the guest memory, including hotplug memory.
//!
//! The boot memory of a machine never changes, not even after a reboot. Hotplug memory follows it,
//! in blocks.

use std::num::NonZeroUsize;
use std::thread;

use kiln_memory::{
    Backing, GuestMemory, MemoryError, PluggableRange, RamRange, ReservedPageSize, pluggable_range,
};
use kiln_spec::{HugePages, MemoryLoad, MemorySpec, VmSpec};
use kiln_units::ByteSize;
use serde::{Deserialize, Serialize};

use super::architecture::boot_memory_layout;
use super::{MachineError, MachineState};

/// The address ranges of the guest memory, and its allocation on the host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemoryLayout {
    /// The boot memory.
    boot: Vec<RamRange>,
    /// The region for hotplug memory.
    pluggable: Option<PluggableRange>,
    /// The plugged ranges in this region, without adjacent ones.
    plugged: Vec<RamRange>,
    /// The pages of the host.
    huge_pages: HugePages,
    /// Whether all memory is allocated before the guest runs.
    prefault: bool,
    /// The processes that can access the memory.
    visibility: Visibility,
}

/// The processes that can access the guest memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Visibility {
    /// Only the process of the VM. Boots are fastest with such memory, and it can be forked.
    Private,
    /// Also the back ends of vhost-user devices, which map the memory from a file.
    Shared,
}

impl Visibility {
    /// Returns the visibility that a VM requires, for its devices and for those that a client may
    /// add.
    fn of_spec(spec: &VmSpec) -> Self {
        if spec.has_shared_memory() {
            Self::Shared
        } else {
            Self::Private
        }
    }
}

/// The state of hotplug memory.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GrownMemory {
    /// The boot memory size.
    boot_size: ByteSize,
    /// The plugged blocks.
    blocks: Vec<BlockRun>,
}

/// A range of adjacent blocks.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct BlockRun {
    /// The index of the first block.
    first: u64,
    /// The number of blocks.
    count: u64,
}

impl MemoryLayout {
    /// Returns the layout of a guest that boots with the current memory size in its spec.
    ///
    /// # Errors
    ///
    /// Fails if the address space is too small for the maximum size.
    pub(super) fn of_spec(spec: &VmSpec) -> Result<Self, MachineError> {
        let visibility = Visibility::of_spec(spec);
        Self::new(&spec.memory, spec.memory.size, visibility)
    }

    /// Returns the layout of a saved guest.
    ///
    /// # Errors
    ///
    /// Fails if the state is invalid.
    pub fn of_state(state: &MachineState) -> Result<Self, MachineError> {
        Self::of_guest(&state.spec, state.memory.as_ref())
    }

    /// Returns the layout of a guest with this spec and this hotplug memory.
    ///
    /// # Errors
    ///
    /// Fails if the memory does not match the spec.
    pub(crate) fn of_guest(
        spec: &VmSpec,
        grown: Option<&GrownMemory>,
    ) -> Result<Self, MachineError> {
        let memory = &spec.memory;
        let visibility = Visibility::of_spec(spec);
        let Some(grown) = grown else {
            return Self::new(memory, memory.size, visibility);
        };
        Self::new(memory, grown.boot_size, visibility)?.with(grown)
    }

    /// Returns the layout with plugged blocks.
    fn with(self, grown: &GrownMemory) -> Result<Self, MachineError> {
        // A guest with other ranges would be refused too, but only after they are all plugged.
        let are_separate = grown.blocks.is_sorted_by(|run, next| run.is_before(*next));
        let pluggable = self.pluggable.filter(|_| are_separate);
        let plugged = pluggable.and_then(|pluggable| {
            let ranges = grown.blocks.iter().map(|run| run.range_in(&pluggable));
            ranges.collect::<Option<_>>()
        });
        let problem = "the hotplug memory contains invalid blocks";
        let plugged = plugged.ok_or(MachineError::WrongState { problem })?;
        Ok(Self { plugged, ..self })
    }

    /// Returns the layout of a guest with this boot memory size, and with the maximum size in the
    /// spec.
    fn new(
        spec: &MemorySpec,
        boot_size: ByteSize,
        visibility: Visibility,
    ) -> Result<Self, MachineError> {
        let at_boot = MemorySpec {
            size: boot_size,
            ..spec.clone()
        };
        if boot_size > spec.size || at_boot.validate().is_err() {
            return Err(MachineError::WrongState {
                problem: "the boot memory size contradicts the spec",
            });
        }
        let boot = boot_memory_layout(boot_size);
        let pluggable = match (at_boot.room_to_grow(), spec.max) {
            (Some(room), Some(max)) => {
                let range = pluggable_range(&boot, room, MemorySpec::block_size(max));
                let problem = "the maximum memory size exceeds the address space";
                Some(range.ok_or(MachineError::WrongState { problem })?)
            }
            _ => None,
        };
        Ok(Self {
            boot,
            pluggable,
            plugged: Vec::new(),
            huge_pages: spec.huge_pages,
            prefault: spec.prefault,
            visibility,
        })
    }

    /// Creates the guest memory. The host allocates its pages later.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot provide the memory.
    pub fn allocate(&self) -> Result<GuestMemory, MemoryError> {
        let memory = self.allocate_without_advice()?;
        memory.advise()?;
        Ok(memory)
    }

    /// Like [`Self::allocate`], but [`GuestMemory::advise`] must follow before the first access.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot provide the memory.
    pub(super) fn allocate_without_advice(&self) -> Result<GuestMemory, MemoryError> {
        let reserved = match self.huge_pages {
            HugePages::Reserved2Mib => Some(ReservedPageSize::TwoMebibytes),
            HugePages::Reserved1Gib => Some(ReservedPageSize::OneGibibyte),
            HugePages::Transparent | HugePages::Off => None,
        };
        let has_small_pages = self.huge_pages == HugePages::Off;
        let backing = match (self.visibility, reserved) {
            (Visibility::Private, Some(size)) => Backing::ReservedPages(size),
            (Visibility::Private, None) if has_small_pages => Backing::SmallPages,
            (Visibility::Private, None) => Backing::Private,
            (Visibility::Shared, Some(size)) => Backing::MemfdOfReservedPages(size),
            (Visibility::Shared, None) if has_small_pages => Backing::MemfdOfSmallPages,
            (Visibility::Shared, None) => Backing::Memfd,
        };
        let memory = GuestMemory::without_advice(&self.boot, self.pluggable, backing)?;
        if self.visibility == Visibility::Shared {
            memory.open_write_log()?;
        }
        for range in &self.plugged {
            memory.plug(*range)?;
        }
        Ok(memory)
    }

    /// Returns when the content of a snapshot has to be read if the client requests `load`. The
    /// kernel can only map files, and move pages under a running guest, in private memory without
    /// reserved pages. A back end would also see missing pages as zeros.
    pub(super) fn load(&self, load: MemoryLoad) -> MemoryLoad {
        let is_shared = self.visibility == Visibility::Shared;
        if self.prefault || is_shared || self.huge_pages.reserved_size().is_some() {
            MemoryLoad::Eager
        } else {
            load
        }
    }

    /// Returns whether all memory is allocated before the guest runs.
    pub(crate) fn is_prefaulted(&self) -> bool {
        self.prefault
    }

    /// Allocates the pages of restored memory if the spec requests this.
    ///
    /// # Errors
    ///
    /// Fails if the host has too little memory.
    pub(crate) fn prefault(&self, memory: &GuestMemory) -> Result<(), MemoryError> {
        if self.prefault {
            prefault(memory)?;
        }
        Ok(())
    }

    /// Returns the total size, with all hotplug memory plugged.
    #[must_use]
    pub fn size(&self) -> ByteSize {
        let boot = self.boot.iter().copied();
        let ranges = boot.chain(self.pluggable.map(|pluggable| pluggable.range));
        ranges.fold(ByteSize::ZERO, |sum, range| {
            sum.checked_add(range.size).unwrap_or(sum)
        })
    }

    /// Returns whether a guest memory has this layout.
    pub(super) fn is_of(&self, memory: &GuestMemory) -> bool {
        memory.boot_ranges().eq(self.boot.iter().copied())
            && memory.pluggable() == self.pluggable
            && plugged_ranges(memory) == self.plugged
    }
}

impl GrownMemory {
    /// Returns the state of the hotplug memory, if there is any.
    pub(super) fn of(memory: &GuestMemory) -> Option<Self> {
        let PluggableRange { range, block_size } = memory.pluggable()?;
        let number = |size: ByteSize| size.as_u64() / block_size.as_u64();
        let blocks = plugged_ranges(memory).into_iter().map(|plugged| {
            Some(BlockRun {
                first: number(plugged.start.checked_offset_from(range.start)?),
                count: number(plugged.size),
            })
        });
        Some(Self {
            boot_size: boot_size(memory),
            blocks: blocks.collect::<Option<_>>()?,
        })
    }
}

impl BlockRun {
    /// Returns whether there is a block between these blocks and later ones.
    fn is_before(self, next: Self) -> bool {
        let end = self.first.checked_add(self.count);
        end.is_some_and(|end| end < next.first)
    }

    /// Returns the position of the blocks, if the state is valid.
    fn range_in(self, pluggable: &PluggableRange) -> Option<RamRange> {
        let PluggableRange { range, block_size } = pluggable;
        let end = self.first.checked_add(self.count)?;
        let bytes = |blocks: u64| {
            let bytes = blocks.checked_mul(block_size.as_u64());
            bytes.map(ByteSize::from_bytes)
        };
        let is_valid = self.count > 0 && bytes(end)? <= range.size;
        is_valid.then_some(RamRange {
            start: range.start.checked_add(bytes(self.first)?)?,
            size: bytes(self.count)?,
        })
    }
}

/// Returns the plugged ranges of a guest, without adjacent ones.
fn plugged_ranges(memory: &GuestMemory) -> Vec<RamRange> {
    let mut ranges: Vec<RamRange> = Vec::new();
    for block in memory.plugged_blocks() {
        match ranges.last_mut() {
            Some(last) if last.start.checked_add(last.size) == Some(block.start) => {
                // The two ranges are adjacent.
                last.size = last.size.checked_add(block.size).unwrap_or(last.size);
            }
            _ => ranges.push(block),
        }
    }
    ranges
}

/// Allocates the pages of guest memory now, with a thread for each CPU of the process.
pub(super) fn prefault(memory: &GuestMemory) -> Result<(), MemoryError> {
    let threads = thread::available_parallelism().unwrap_or(NonZeroUsize::MIN);
    memory.allocate_all(threads)
}

/// Returns the boot memory size of a guest.
pub(super) fn boot_size(memory: &GuestMemory) -> ByteSize {
    memory.boot_ranges().fold(ByteSize::ZERO, |sum, range| {
        sum.checked_add(range.size).unwrap_or(sum)
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Returns a layout for these sizes in MiB: at the boot, now, and at most.
    fn layout(boot: u32, size: u32, max: u32) -> Result<MemoryLayout, MachineError> {
        let spec = MemorySpec {
            size: ByteSize::from_mib(size),
            max: Some(ByteSize::from_mib(max)),
            ..MemorySpec::default()
        };
        MemoryLayout::new(&spec, ByteSize::from_mib(boot), Visibility::Private)
    }

    /// Returns the state of a guest with 256 MiB of boot memory and these blocks.
    fn grown(blocks: &[(u64, u64)]) -> GrownMemory {
        let blocks = blocks.iter();
        GrownMemory {
            boot_size: ByteSize::from_mib(256),
            blocks: blocks
                .map(|&(first, count)| BlockRun { first, count })
                .collect(),
        }
    }

    #[test]
    fn blocks_are_preserved_by_a_save() {
        let empty = layout(256, 512, 1024).unwrap();
        let memory = empty.allocate().unwrap();
        assert!(empty.is_of(&memory));
        assert_eq!(GrownMemory::of(&memory), Some(grown(&[])));

        let state = grown(&[(1, 3), (9, 1)]);
        let layout = empty.clone().with(&state).unwrap();
        let memory = layout.allocate().unwrap();
        assert_eq!(memory.plugged_blocks().count(), 4);
        assert_eq!(GrownMemory::of(&memory), Some(state));
        assert!(layout.is_of(&memory));
        assert!(!empty.is_of(&memory));
    }

    #[test]
    fn other_processes_can_receive_shared_memory() {
        for (fields, is_shared) in [
            (json!({}), false),
            (json!({ "memory": { "shared": true, "max": "1GiB" } }), true),
            (
                json!({ "vhost_user": [{ "type": "block", "socket": "/s" }] }),
                true,
            ),
        ] {
            let mut document = json!({ "boot": { "kernel": "/vmlinux" } });
            let fields = fields.as_object().unwrap().clone();
            document.as_object_mut().unwrap().extend(fields);
            let spec = VmSpec::from_value(document).unwrap();
            let memory = MemoryLayout::of_spec(&spec).unwrap().allocate().unwrap();
            assert_eq!(memory.file().is_some(), is_shared);
            assert_eq!(memory.write_log().is_some(), is_shared);
        }
    }

    #[test]
    fn an_invalid_state_is_refused() {
        assert!(layout(512, 256, 1024).is_err());
        assert!(layout(0, 256, 1024).is_err());
        assert!(layout(255, 256, 1024).is_err());

        for blocks in [
            &[(0, 0)][..],
            &[(1023, 2)],
            &[(1 << 50, 1)],
            &[(0, u64::MAX)],
            &[(u64::MAX, 1)],
            // Kiln saves separate ranges in ascending order.
            &[(1, 1), (1, 1)],
            &[(1, 3), (2, 1)],
            &[(1, 1), (2, 1)],
            &[(5, 1), (1, 1)],
        ] {
            let layout = layout(256, 512, 1024).unwrap();
            let refused = layout.with(&grown(blocks));
            assert!(refused.is_err(), "{blocks:?}");
        }
        // The guest has no hotplug memory.
        let layout = layout(256, 256, 256).unwrap();
        assert_eq!(GrownMemory::of(&layout.allocate().unwrap()), None);
        assert!(layout.with(&grown(&[])).is_err());
    }
}
