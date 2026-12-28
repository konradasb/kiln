//! The guest memory, whose size can change while the VM runs.

use kiln_units::ByteSize;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::overrides::is_default;
use crate::validation::PAGE_SIZE;
use crate::{SpecError, VmSpec, schema};

/// The minimum block size. Linux does not support smaller blocks.
const SMALLEST_BLOCK: ByteSize = ByteSize::from_mib(2);

/// The maximum number of blocks. A restore and a fork register each block of the guest with the
/// hypervisor. This takes about 14 ms for the maximum number, and 200 ms for eight times as many
/// blocks.
const MAX_BLOCKS: u64 = 512;

/// The memory of a VM.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemorySpec {
    /// The size at boot, a multiple of 4KiB. With a `max`, the size can be changed while the VM
    /// runs, but not to less than the size at boot.
    #[schemars(schema_with = "schema::size")]
    #[schemars(extend("x-kiln-host-resource" = [{ "kind": "memory" }]))]
    pub size: ByteSize,
    /// The maximum size while the VM runs. By default, the size is fixed. The difference from
    /// `size` must be a multiple of the step: 2MiB for a `max` of up to 1GiB, and more for a larger
    /// one, such as 8MiB for 4GiB. The guest needs a virtio-mem driver.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "schema::size")]
    #[schemars(extend("x-kiln-host-resource" = [{ "kind": "memory" }]))]
    pub max: Option<ByteSize>,
    /// Whether to track changes to memory from the first snapshot or restore on, so that later
    /// snapshots can be incremental. Tracking makes the guest slower. The back ends of vhost-user
    /// devices must then be able to log their writes.
    pub track_changes: bool,
    /// The pages of the host that contain the memory.
    #[serde(skip_serializing_if = "is_default")]
    #[schemars(extend("x-kiln-host-resource" = [{ "kind": "reserved-huge-pages" }]))]
    pub huge_pages: HugePages,
    /// Whether the host allocates all memory before the guest starts. By default, it allocates each
    /// page at the first use. A restore then reads all memory before the guest runs.
    #[serde(skip_serializing_if = "is_default")]
    pub prefault: bool,
    /// Whether other processes can receive the memory, so that vhost-user devices can be added
    /// while the VM runs. The memory of a VM with such devices in `vhost_user` is always shared.
    /// Shared memory has no transparent huge pages, and a restore reads all of it before the guest
    /// runs.
    #[serde(skip_serializing_if = "is_default")]
    pub shared: bool,
}

/// The pages of the host that contain guest memory.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub enum HugePages {
    /// Huge pages of 2 MiB if the host has free ones, and otherwise pages of 4 KiB.
    #[default]
    #[serde(rename = "transparent")]
    Transparent,
    /// Pages of 4 KiB. An idle guest needs less memory of the host, but every guest is slower.
    #[serde(rename = "off")]
    Off,
    /// Pages of 2 MiB that the administrator has reserved (`vm.nr_hugepages`). The host sets all
    /// memory of the VM aside until the VM is removed.
    #[serde(rename = "reserved-2MiB")]
    Reserved2Mib,
    /// Like `reserved-2MiB`, with pages of 1 GiB.
    #[serde(rename = "reserved-1GiB")]
    Reserved1Gib,
}

impl HugePages {
    /// Returns the size of the reserved pages, or `None` if no pages are reserved.
    #[must_use]
    pub fn reserved_size(self) -> Option<ByteSize> {
        match self {
            Self::Transparent | Self::Off => None,
            Self::Reserved2Mib => Some(ByteSize::from_mib(2)),
            Self::Reserved1Gib => Some(ByteSize::from_gib(1)),
        }
    }
}

impl Default for MemorySpec {
    fn default() -> Self {
        Self {
            size: ByteSize::from_mib(512),
            max: None,
            track_changes: false,
            huge_pages: HugePages::Transparent,
            prefault: false,
            shared: false,
        }
    }
}

impl MemorySpec {
    /// Returns the size of the blocks in which the memory grows up to `max`. The block size is a
    /// power of two, and does not depend on the current size.
    #[must_use]
    pub fn block_size(max: ByteSize) -> ByteSize {
        let needed = max.as_u64().div_ceil(MAX_BLOCKS);
        // For larger values, no power of two exists. The allocation of the memory fails in any
        // case.
        let block = needed.checked_next_power_of_two().unwrap_or(1 << 63);
        ByteSize::from_bytes(block).max(SMALLEST_BLOCK)
    }

    /// Returns the maximum growth, or `None` for a fixed size.
    #[must_use]
    pub fn room_to_grow(&self) -> Option<ByteSize> {
        let room = self.max?.checked_sub(self.size)?;
        (room > ByteSize::ZERO).then_some(room)
    }

    /// Returns the settings with a new size, for a guest with this size at boot.
    ///
    /// # Errors
    ///
    /// Fails if the guest does not support the new size.
    pub fn resized(&self, size: ByteSize, boot_size: ByteSize) -> Result<Self, SpecError> {
        let error = |message| {
            let error = SpecError::invalid(message);
            Err(error.within_field("size").within_field("memory"))
        };
        let Some(max) = self.max.filter(|max| *max > boot_size) else {
            if size == boot_size {
                return Ok(self.clone());
            }
            return error(format!(
                "{size} is invalid: the size is fixed at {boot_size}, as `memory.max` is not larger"
            ));
        };
        let block = Self::block_size(max);
        let growth = size.checked_sub(boot_size);
        if size > max || !growth.is_some_and(|growth| growth.is_multiple_of(block)) {
            return error(format!(
                "{size} is invalid: must be from {boot_size}, the size at boot, to {max}, in steps \
                 of {block}"
            ));
        }
        Ok(Self {
            size,
            ..self.clone()
        })
    }

    /// Checks the sizes.
    ///
    /// # Errors
    ///
    /// Fails if the size at boot is invalid, or if the maximum size is not reachable in whole
    /// blocks.
    pub fn validate(&self) -> Result<(), SpecError> {
        let Self { size, max, .. } = self;
        if *size == ByteSize::ZERO || !size.is_multiple_of(PAGE_SIZE) {
            let message = format!("{size} is invalid: must be a nonzero multiple of {PAGE_SIZE}");
            return Err(SpecError::invalid(message).within_field("size"));
        }
        let Some(max) = max else {
            return Ok(());
        };
        let block = Self::block_size(*max);
        let is_valid = max
            .checked_sub(*size)
            .is_some_and(|room| room.is_multiple_of(block));
        let error = || {
            let message =
                format!("{max} is invalid: must be `size`, or larger by a multiple of {block}");
            SpecError::invalid(message).within_field("max")
        };
        is_valid.then_some(()).ok_or_else(error)
    }

    /// Checks that the other settings of the VM permit the pages of its memory. Reserved pages stay
    /// with the VM, so nothing can return them to the host, and a fork cannot copy them.
    pub(crate) fn check_pages(&self, spec: &VmSpec) -> Result<(), SpecError> {
        let error = |message: String, field| Err(SpecError::invalid(message).within_field(field));
        if let Some(page) = self.huge_pages.reserved_size() {
            if !self.size.is_multiple_of(page) {
                let message = format!(
                    "{} is invalid: must be a multiple of {page}, the size of the `huge_pages`",
                    self.size
                );
                return error(message, "size");
            }
            let conflict = if self.max.is_some() {
                Some("`memory.max`")
            } else if spec.balloon.is_some() {
                Some("`balloon`")
            } else if spec.lifecycle.forkable {
                Some("`lifecycle.forkable`")
            } else {
                None
            };
            if let Some(conflict) = conflict {
                let message = format!(
                    "reserved pages of {page} cannot be combined with {conflict}; use `transparent`"
                );
                return error(message, "huge_pages");
            }
        }
        if self.shared && spec.lifecycle.forkable {
            let message = "a child would share its memory with the parent; remove \
                           `lifecycle.forkable`";
            return error(message.to_owned(), "shared");
        }
        let is_returned = spec
            .balloon
            .is_some_and(|balloon| balloon.free_page_reporting);
        if self.prefault && is_returned {
            let message = "the guest would return the memory at once; set \
                           `balloon.free_page_reporting` to false";
            return error(message.to_owned(), "prefault");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_number_of_blocks_is_limited() {
        for (max, block_mib) in [(1, 2), (2, 4), (3, 8), (4, 8), (64, 128), (1025, 4096)] {
            let max = ByteSize::from_gib(max);
            assert_eq!(MemorySpec::block_size(max), ByteSize::from_mib(block_mib));
        }
        assert!(MemorySpec::block_size(ByteSize::from_bytes(u64::MAX)) > SMALLEST_BLOCK);
    }

    #[test]
    fn the_size_cannot_fall_below_the_size_at_boot() {
        let mib = ByteSize::from_mib;
        let memory = MemorySpec {
            size: mib(1024),
            max: Some(mib(4096)),
            ..MemorySpec::default()
        };
        for (size, is_valid) in [
            (512, true),
            (520, true),
            (4096, true),
            (504, false),
            (516, false),
            (4104, false),
        ] {
            let resized = memory.resized(mib(size), mib(512));
            assert_eq!(resized.is_ok(), is_valid, "{size}");
            assert!(resized.is_err() || resized.unwrap().size == mib(size));
        }
        let error = memory.resized(mib(256), mib(512)).unwrap_err();
        let expected = "`memory.size`: 256MiB is invalid: must be from 512MiB, the size at boot, \
                        to 4GiB, in steps of 8MiB";
        assert_eq!(error.to_string(), expected);
        for max in [None, Some(mib(512))] {
            let fixed = MemorySpec {
                size: mib(512),
                max,
                ..MemorySpec::default()
            };
            assert!(fixed.resized(mib(512), mib(512)).is_ok());
            assert!(fixed.resized(mib(514), mib(512)).is_err());
        }
    }

    #[test]
    fn the_pages_of_the_memory_match_the_other_settings() {
        let problem = |toml: &str| {
            let toml = format!("[boot]\nkernel = \"/k\"\n{toml}");
            let spec = VmSpec::from_toml(&toml).unwrap();
            spec.validate().err().map(|error| error.to_string())
        };
        for valid in [
            "[memory]\nhuge_pages = \"off\"\nmax = \"1GiB\"\n[balloon]",
            "[memory]\nhuge_pages = \"reserved-2MiB\"\nsize = \"6MiB\"",
            "[memory]\nhuge_pages = \"reserved-1GiB\"\nsize = \"2GiB\"\nprefault = true",
            "[memory]\nprefault = true\n[balloon]\nfree_page_reporting = false",
            "[memory]\nshared = true\nmax = \"1GiB\"\ntrack_changes = true\n[balloon]",
        ] {
            assert_eq!(problem(valid), None);
        }
        for (invalid, expected) in [
            (
                "[memory]\nhuge_pages = \"reserved-2MiB\"\nsize = \"5MiB\"",
                "`memory.size`: 5MiB is invalid: must be a multiple of 2MiB",
            ),
            (
                "[memory]\nhuge_pages = \"reserved-2MiB\"\nmax = \"1GiB\"",
                "`memory.huge_pages`: reserved pages of 2MiB cannot be combined with `memory.max`",
            ),
            (
                "[memory]\nhuge_pages = \"reserved-2MiB\"\n[balloon]",
                "`memory.huge_pages`: reserved pages of 2MiB cannot be combined with `balloon`",
            ),
            (
                "[memory]\nhuge_pages = \"reserved-2MiB\"\n[lifecycle]\nforkable = true",
                "`memory.huge_pages`: reserved pages of 2MiB cannot be combined with `lifecycle.",
            ),
            (
                "[memory]\nshared = true\n[lifecycle]\nforkable = true",
                "`memory.shared`: a child would share its memory with the parent",
            ),
            (
                "[memory]\nprefault = true\n[balloon]",
                "`memory.prefault`: the guest would return the memory at once",
            ),
        ] {
            let problem = problem(invalid).unwrap();
            assert!(problem.starts_with(expected), "{problem}");
        }
    }

    #[test]
    fn memory_grows_in_whole_blocks() {
        let memory = |size, max| MemorySpec {
            size: ByteSize::from_mib(size),
            max: Some(ByteSize::from_mib(max)),
            ..MemorySpec::default()
        };
        let room = memory(512, 1024).room_to_grow();
        assert_eq!(room, Some(ByteSize::from_mib(512)));
        assert_eq!(memory(512, 512).room_to_grow(), None);
        assert_eq!(MemorySpec::default().room_to_grow(), None);
        for (size, max, is_valid) in [
            (512, 1024, true),
            (512, 512, true),
            (511, 1023, true),
            (511, 1024, false),
            (512, 256, false),
            (512, 4096, true),
            (516, 4096, false),
        ] {
            let checked = memory(size, max).validate();
            assert_eq!(checked.is_ok(), is_valid, "{size} {max}");
        }
    }
}
