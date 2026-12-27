//! The description of a VM that precedes its memory.

use std::env::consts::ARCH;

use kiln_spec::VmSpec;
use serde::{Deserialize, Serialize};

use crate::machine::{GrownMemory, ProcessorDescription};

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
    /// The state of the hotplug memory, if there is any. It cannot change during a migration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) memory: Option<GrownMemory>,
}

impl Outline {
    /// Returns the outline of a VM on this host.
    pub(crate) fn of(
        spec: &VmSpec,
        processor: ProcessorDescription,
        memory: Option<GrownMemory>,
    ) -> Self {
        Self {
            kiln: env!("CARGO_PKG_VERSION").to_owned(),
            architecture: ARCH.to_owned(),
            spec: spec.clone(),
            processor,
            memory,
        }
    }
}
