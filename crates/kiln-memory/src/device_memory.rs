//! Registers of a device of the host, which a guest accesses without an exit.
//!
//! The registers are not RAM. A read can have a side effect, so Kiln itself never accesses this
//! mapping. Only the hypervisor receives its address.
#![expect(
    unsafe_code,
    reason = "registers are mapped from the file of the device"
)]

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::ptr::{self, NonNull};

use kiln_units::ByteSize;
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

/// The mapped registers of a device. They are unmapped on drop.
#[derive(Debug)]
pub struct DeviceMemory {
    /// The first byte.
    start: NonNull<u8>,
    /// The size.
    size: ByteSize,
    /// The DMA buffer with the same registers, if other devices can access them through it.
    buffer: Option<OwnedFd>,
}

// SAFETY: this value is the only owner of the mapping, which has no thread affinity.
unsafe impl Send for DeviceMemory {}

// SAFETY: no method accesses the mapped registers.
unsafe impl Sync for DeviceMemory {}

impl DeviceMemory {
    /// Maps registers from the file of a device. The offset and the size must be multiples of the
    /// page size.
    ///
    /// # Errors
    ///
    /// Fails if the device does not allow the mapping.
    pub fn map(file: BorrowedFd<'_>, offset: u64, size: ByteSize) -> io::Result<Self> {
        let protection = ProtFlags::READ | ProtFlags::WRITE;
        let length = size.as_usize();
        // SAFETY: the kernel selects unused addresses, so the call changes no existing memory.
        let start = unsafe {
            mmap(
                ptr::null_mut(),
                length,
                protection,
                MapFlags::SHARED,
                file,
                offset,
            )
        }?;
        let start = NonNull::new(start.cast()).ok_or(io::ErrorKind::AddrNotAvailable)?;
        Ok(Self {
            start,
            size,
            buffer: None,
        })
    }

    /// Adds the DMA buffer with the same registers.
    #[must_use]
    pub fn with_buffer(mut self, buffer: OwnedFd) -> Self {
        self.buffer = Some(buffer);
        self
    }

    /// Returns the DMA buffer with the same registers, if there is one.
    #[must_use]
    pub fn buffer(&self) -> Option<BorrowedFd<'_>> {
        self.buffer.as_ref().map(OwnedFd::as_fd)
    }

    /// Returns the address in this process, for the hypervisor. It must not be accessed.
    #[must_use]
    pub fn as_ptr(&self) -> *const u8 {
        self.start.as_ptr()
    }

    /// Returns the size.
    #[must_use]
    pub fn size(&self) -> ByteSize {
        self.size
    }
}

impl Drop for DeviceMemory {
    fn drop(&mut self) {
        // SAFETY: `map` created exactly this mapping, and no copy of the address outlives this
        // value.
        let result = unsafe { munmap(self.start.as_ptr().cast(), self.size.as_usize()) };
        if let Err(error) = result {
            log::error!("cannot unmap the registers of a device: {error}");
        }
    }
}

#[cfg(target_os = "linux")]
#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::fd::AsFd;

    use rustix::fs::{MemfdFlags, memfd_create};

    use super::*;

    #[test]
    fn a_file_is_mapped_at_its_offset() {
        let file = File::from(memfd_create("registers", MemfdFlags::empty()).unwrap());
        file.set_len(0x3000).unwrap();
        let size = ByteSize::from_bytes(0x2000);
        let memory = DeviceMemory::map(file.as_fd(), 0x1000, size).unwrap();
        assert_eq!(memory.size(), size);
        assert!(memory.as_ptr().addr().is_multiple_of(4096));
        assert!(DeviceMemory::map(file.as_fd(), 0x10, size).is_err());
    }
}
