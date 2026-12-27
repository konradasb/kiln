//! Compressed kernels. They are decompressed directly into guest memory, so this process never
//! contains a copy.

use std::io;

use kiln_compressed_kernel::{CompressedKernel, DecodeError, Destination};
use kiln_memory::{GuestMemory, RamRange};
use kiln_units::ByteSize;

use crate::BootError;

/// A compressed kernel, and its position in guest memory.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CompressedImage<'file> {
    /// The kernel.
    pub(super) kernel: CompressedKernel<'file>,
    /// The guest memory for the kernel, which has the size in the header of the kernel.
    pub(super) range: RamRange,
}

impl CompressedImage<'_> {
    /// Decompresses the kernel into guest memory, which must be zeroed.
    pub(crate) fn load(&self, memory: &GuestMemory) -> Result<(), BootError> {
        let mut destination = KernelMemory {
            memory,
            range: self.range,
        };
        self.kernel.decode(&mut destination, self.range.size)?;
        Ok(())
    }
}

impl From<DecodeError> for BootError {
    fn from(error: DecodeError) -> Self {
        match error {
            DecodeError::Read { source } => Self::ReadKernel { source },
            DecodeError::Store { source } => Self::StoreKernel { source },
            DecodeError::UnsupportedCompression { compression } => {
                Self::UnsupportedCompression { compression }
            }
            DecodeError::Invalid { problem } => Self::InvalidKernel { problem },
            DecodeError::TooLarge { .. } => Self::InvalidKernel {
                problem: "its content is larger than the size in its header",
            },
        }
    }
}

/// The guest memory of a kernel.
struct KernelMemory<'memory> {
    /// The memory of the guest.
    memory: &'memory GuestMemory,
    /// The part for the kernel. The decoder respects its size, so only the start is relevant.
    range: RamRange,
}

impl Destination for KernelMemory<'_> {
    fn write(&mut self, offset: ByteSize, bytes: &[u8]) -> io::Result<()> {
        // New memory is already zeroed, and needs no host memory until the guest uses it. A
        // compressed kernel ends with its zero-initialised variables.
        if bytes.iter().all(|byte| *byte == 0) {
            return Ok(());
        }
        let address = self.range.start.checked_add(offset);
        let address = address.ok_or(io::ErrorKind::InvalidInput)?;
        self.memory
            .write_bytes(address, bytes)
            .map_err(io::Error::other)
    }

    fn read(&self, offset: ByteSize, bytes: &mut [u8]) -> io::Result<()> {
        let address = self.range.start.checked_add(offset);
        let address = address.ok_or(io::ErrorKind::InvalidInput)?;
        self.memory
            .read_bytes(address, bytes)
            .map_err(io::Error::other)
    }
}
