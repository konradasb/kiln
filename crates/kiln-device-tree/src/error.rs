//! The error of the device tree.

use kiln_units::ByteSize;
use thiserror::Error;

/// Reasons why the hardware cannot be described.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum DeviceTreeError {
    /// The device tree is larger than Linux permits.
    #[error("the device tree has {size}, but Linux reads at most {limit}")]
    TooLarge {
        /// The size of the tree.
        size: ByteSize,
        /// The maximum size.
        limit: ByteSize,
    },
}
