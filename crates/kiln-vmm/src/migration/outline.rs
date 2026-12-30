//! The description of a VM that precedes its memory.

use std::env::consts::ARCH;
use std::ops::Not;

use kiln_block::OverlayOutline;
use kiln_spec::{DiskSpec, VmSpec};
use serde::{Deserialize, Serialize};

use crate::machine::{GrownMemory, ProcessorDescription};
use crate::system;

/// Everything that the destination needs to check its host and to allocate the memory.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Outline {
    /// The version of Kiln on the source.
    pub(crate) kiln: String,
    /// The architecture of the guest.
    pub(crate) architecture: String,
    /// The spec, including all generated values.
    pub(crate) spec: VmSpec,
    /// The processor of the vCPUs, as the guest knows it.
    pub(crate) processor: ProcessorDescription,
    /// The state of the hotplug memory, if there is any. The device refuses all changes of the
    /// guest until the end of the migration ([`HeldBlocks`](kiln_memory_hotplug::HeldBlocks)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) memory: Option<GrownMemory>,
    /// The overlays whose contents the source sends, in the order of their numbers in the messages.
    /// Kiln 1.0 refuses an outline with this field, because it does not know the messages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) copied_overlays: Vec<CopiedOverlay>,
    /// Whether the state of the interrupt controller will be in the private format of macOS, which
    /// only a Mac can continue. Older versions, which run VMs only on Linux, refuse an outline with
    /// this field.
    #[serde(default, skip_serializing_if = "Not::not")]
    pub(crate) has_opaque_interrupt_state: bool,
}

/// An overlay whose contents the source sends.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CopiedOverlay {
    /// The ID of the disk.
    pub(crate) disk: String,
    /// The size of the disk in sectors.
    sector_count: u64,
    /// The size of the base in sectors.
    base_sector_count: u64,
    /// The ID of the contents of the layers in the spec, as 32 hexadecimal digits, or zeros for the
    /// base.
    below: String,
}

impl CopiedOverlay {
    /// Returns the description of the overlay of this disk.
    pub(crate) fn of(disk: String, contents: &OverlayOutline) -> Self {
        Self {
            disk,
            sector_count: contents.sector_count,
            base_sector_count: contents.base_sector_count,
            below: format!("{:032x}", contents.below),
        }
    }

    /// Returns the description of the contents, or `None` if it is invalid.
    pub(crate) fn contents(&self) -> Option<OverlayOutline> {
        Some(OverlayOutline {
            sector_count: self.sector_count,
            base_sector_count: self.base_sector_count,
            below: u128::from_str_radix(&self.below, 16).ok()?,
        })
    }
}

impl Outline {
    /// Returns the outline of a VM on this host.
    pub(crate) fn of(
        spec: &VmSpec,
        processor: ProcessorDescription,
        memory: Option<GrownMemory>,
        copied_overlays: Vec<CopiedOverlay>,
    ) -> Self {
        Self {
            kiln: env!("CARGO_PKG_VERSION").to_owned(),
            architecture: ARCH.to_owned(),
            spec: spec.clone(),
            processor,
            memory,
            copied_overlays,
            has_opaque_interrupt_state: system::HAS_OPAQUE_INTERRUPT_STATE,
        }
    }

    /// Returns whether the source sends the persistent overlay of this disk.
    pub(crate) fn copies_overlay_of(&self, disk: &DiskSpec) -> bool {
        let mut copied = self.copied_overlays.iter();
        copied.any(|copied| Some(&copied.disk) == disk.id.as_ref())
    }
}
