//! The memory balloon, through which the guest returns memory to the host.

use kiln_units::ByteSize;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::validation::PAGE_SIZE;
use crate::{MemorySpec, SpecError, schema};

/// The memory balloon of a VM. The host reclaims the memory that the guest puts into the balloon or
/// reports as free.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BalloonSpec {
    /// The target size of the balloon, a multiple of 4KiB. The guest cannot use this memory, except
    /// through `deflate_on_oom`. The size can be changed while the VM runs.
    #[schemars(schema_with = "schema::size")]
    pub size: ByteSize,
    /// Whether the guest continuously reports free memory to the host. The guest can use that
    /// memory again at any time.
    pub free_page_reporting: bool,
    /// Whether the guest takes memory back from the balloon before its kernel kills a process for
    /// lack of memory.
    pub deflate_on_oom: bool,
}

impl Default for BalloonSpec {
    fn default() -> Self {
        Self {
            size: ByteSize::ZERO,
            free_page_reporting: true,
            deflate_on_oom: true,
        }
    }
}

impl BalloonSpec {
    /// Checks that the balloon is smaller than the guest memory.
    pub(crate) fn check(&self, memory: &MemorySpec) -> Result<(), SpecError> {
        if self.size < memory.size && self.size.is_multiple_of(PAGE_SIZE) {
            return Ok(());
        }
        let text = format!(
            "{} is invalid: must be a multiple of {PAGE_SIZE}, and smaller than the memory of {}",
            self.size, memory.size
        );
        Err(SpecError::invalid(text).within_field("size"))
    }
}

/// Changed settings of the balloon.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BalloonOverrides {
    /// The new target size of the balloon.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "schema::size")]
    pub size: Option<ByteSize>,
}
