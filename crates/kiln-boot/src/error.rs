//! Errors of the boot loader.

use std::io;

use kiln_memory::MemoryError;
use kiln_units::{ByteSize, GuestAddress};
use thiserror::Error;

use crate::architecture;

/// Reasons why a guest cannot be booted.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum BootError {
    /// The kernel could not be read.
    #[error("cannot read the kernel: {source}")]
    ReadKernel {
        /// The I/O error.
        source: io::Error,
    },
    /// The initramfs could not be read.
    #[error("cannot read the initramfs: {source}")]
    ReadInitramfs {
        /// The I/O error.
        source: io::Error,
    },
    /// The format of the kernel is not supported.
    #[error("{}", architecture::UNKNOWN_FORMAT)]
    UnknownFormat,
    /// The format of the firmware is not supported.
    #[error("{}", architecture::UNKNOWN_FIRMWARE_FORMAT)]
    UnknownFirmwareFormat,
    /// The kernel violates the rules of its format.
    #[error("the kernel file is invalid: {problem}")]
    InvalidKernel {
        /// The violated rule.
        problem: &'static str,
    },
    /// The kernel lacks a required feature.
    #[error("the kernel is not supported: {problem}")]
    UnsupportedKernel {
        /// The missing feature.
        problem: &'static str,
    },
    /// The processor does not support the page size of the kernel.
    #[error(
        "the kernel is not supported: its pages have {size}, which the processor of this host does \
         not support; use a kernel with pages of 4KiB"
    )]
    UnsupportedPageSize {
        /// The size of a page.
        size: ByteSize,
    },
    /// The kernel is compressed in a format that Kiln cannot decompress.
    #[error(
        "the kernel is not supported: it is compressed with {compression}, and Kiln supports only \
         gzip and zstd"
    )]
    UnsupportedCompression {
        /// The name of the format.
        compression: String,
    },
    /// A decompressed kernel could not be written to guest memory.
    #[error("cannot store the decompressed kernel: {source}")]
    StoreKernel {
        /// The error of the guest memory.
        source: io::Error,
    },
    /// The kernel command line is too long.
    #[error("the kernel arguments have {actual} bytes, but this kernel reads at most {limit}")]
    ArgumentsTooLong {
        /// The length of the arguments in bytes.
        actual: usize,
        /// The maximum length in bytes.
        limit: usize,
    },
    /// The arguments contain a zero byte, which would terminate them early.
    #[error("the kernel arguments contain a zero byte")]
    ZeroInArguments,
    /// The initramfs does not fit above the kernel.
    #[error("an initramfs of {size} does not fit into guest memory above {kernel_end}")]
    InitramfsTooLarge {
        /// The size of the initramfs.
        size: ByteSize,
        /// The end of the kernel.
        kernel_end: GuestAddress,
    },
    /// The guest has no RAM at a required address.
    #[error("the guest has too little memory: {source}")]
    Memory {
        /// The range outside RAM.
        source: MemoryError,
    },
    /// The device tree cannot be created.
    #[cfg(target_arch = "aarch64")]
    #[error("cannot describe the hardware to the guest: {source}")]
    DeviceTree {
        /// The reason.
        #[from]
        source: kiln_device_tree::DeviceTreeError,
    },
    /// The kernel or the initramfs could not be read during the load.
    #[error("cannot load the kernel or the initramfs: {source}")]
    Load {
        /// The I/O error, with the affected range.
        source: MemoryError,
    },
}

impl From<MemoryError> for BootError {
    fn from(source: MemoryError) -> Self {
        match source {
            MemoryError::File { .. } => Self::Load { source },
            _ => Self::Memory { source },
        }
    }
}
