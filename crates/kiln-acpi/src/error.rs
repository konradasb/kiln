//! Errors while creating the ACPI tables.

use kiln_memory::MemoryError;
use thiserror::Error;

/// Error while creating the ACPI tables.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum AcpiError {
    /// The address of a device does not fit in its field.
    #[error("the ACPI tables cannot represent the address {address:#x} of {device}")]
    AddressOutOfReach {
        /// The device.
        device: &'static str,
        /// The address.
        address: u64,
    },
    /// The tables exceed the reserved memory, because the VM has too many vCPUs.
    #[error("the ACPI tables exceed the limit of {limit} bytes")]
    TooLarge {
        /// The size limit in bytes.
        limit: u64,
    },
    /// The guest has no RAM at the address of the tables.
    #[error("the guest has too little memory: {source}")]
    Memory {
        /// The cause.
        #[from]
        source: MemoryError,
    },
}
