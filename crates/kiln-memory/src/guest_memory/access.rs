//! Reads and writes of the content by guest address.

use std::fs::File;

use kiln_units::{ByteSize, GuestAddress};
use zerocopy::{FromBytes, Immutable, IntoBytes};

use super::{FileAccess, GuestMemory};
use crate::MemoryError;
use crate::host_range::{HostRange, WritableHostRange};

impl GuestMemory {
    /// Copies bytes from guest memory, including attached files.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the range is not entirely in RAM or in a file.
    pub fn read_bytes(&self, address: GuestAddress, bytes: &mut [u8]) -> Result<(), MemoryError> {
        let size = ByteSize::from_usize(bytes.len());
        let place = self.place_of_data(address, size, FileAccess::ReadOnly)?;
        let read = place.mapping().read(place.offset, bytes);
        read.ok_or(MemoryError::OutOfBounds { address, size })
    }

    /// Copies bytes to guest memory, including attached files that the guest can write.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the range is not entirely in RAM or in such a file.
    pub fn write_bytes(&self, address: GuestAddress, bytes: &[u8]) -> Result<(), MemoryError> {
        let size = ByteSize::from_usize(bytes.len());
        let place = self.place_of_data(address, size, FileAccess::ReadWrite)?;
        let written = place.mapping().write(place.offset, bytes);
        written.ok_or(MemoryError::OutOfBounds { address, size })?;
        place.mark_written(size);
        Ok(())
    }

    /// Copies instructions to guest memory, and makes them visible to processors that have already
    /// executed the previous instructions there.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the range is not entirely in RAM.
    pub fn write_instructions(
        &self,
        address: GuestAddress,
        bytes: &[u8],
    ) -> Result<(), MemoryError> {
        let size = ByteSize::from_usize(bytes.len());
        let place = self.place_of_data(address, size, FileAccess::ReadWrite)?;
        let written = place.mapping().write_instructions(place.offset, bytes);
        written.ok_or(MemoryError::OutOfBounds { address, size })?;
        place.mark_written(size);
        Ok(())
    }

    /// Reads `size` from `position` of a file into guest memory.
    ///
    /// # Errors
    ///
    /// Fails if the range is not entirely in RAM, or if the file is unreadable or too short.
    pub fn read_from_file(
        &self,
        address: GuestAddress,
        size: ByteSize,
        file: &File,
        position: u64,
    ) -> Result<(), MemoryError> {
        self.access(address, size, |region, offset| {
            let read = region
                .mapping
                .read_from_file(offset, size.as_usize(), file, position)?;
            region.mark_written(offset, size);
            Some(read)
        })?
        .map_err(|source| MemoryError::File {
            address,
            size,
            source,
        })
    }

    /// Copies a value from guest memory. Any bytes are a valid `T`, so the caller must still
    /// validate the value.
    ///
    /// # Errors
    ///
    /// Fails if the value is not entirely in RAM.
    pub fn read<T: FromBytes + IntoBytes>(&self, address: GuestAddress) -> Result<T, MemoryError> {
        let mut value = T::new_zeroed();
        self.read_bytes(address, value.as_mut_bytes())?;
        Ok(value)
    }

    /// Copies a value to guest memory.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the value is not entirely in RAM.
    pub fn write<T: IntoBytes + Immutable>(
        &self,
        address: GuestAddress,
        value: &T,
    ) -> Result<(), MemoryError> {
        self.write_bytes(address, value.as_bytes())
    }

    /// Loads a number with acquire ordering, for example a ring index that the guest writes after
    /// its other data.
    ///
    /// # Errors
    ///
    /// Fails if the number is not in RAM, or if its address is odd.
    pub fn load_acquire(&self, address: GuestAddress) -> Result<u16, MemoryError> {
        check_u16_alignment(address)?;
        self.access(address, U16, |region, offset| {
            region.mapping.load_acquire(offset)
        })
    }

    /// Stores a number with release ordering. A guest that sees the number also sees all previous
    /// writes.
    ///
    /// # Errors
    ///
    /// Fails if the number is not in RAM, or if its address is odd.
    pub fn store_release(&self, address: GuestAddress, value: u16) -> Result<(), MemoryError> {
        check_u16_alignment(address)?;
        self.access(address, U16, |region, offset| {
            region.mapping.store_release(offset, value)?;
            region.mark_written(offset, U16);
            Some(())
        })
    }

    /// Validates a range of RAM that a system call will read, and returns its location. The data of
    /// a device request can also be in an attached file, which only [`IoBuffers`](crate::IoBuffers)
    /// supports.
    ///
    /// # Errors
    ///
    /// Fails if the range is not entirely in RAM.
    pub fn host_range(
        &self,
        address: GuestAddress,
        size: ByteSize,
    ) -> Result<HostRange<'_>, MemoryError> {
        self.access(address, size, |region, offset| {
            HostRange::new(&region.mapping, offset, size)
        })
    }

    /// Validates a range of RAM that a system call will write, and returns its location. The pages
    /// are marked as written when the result is dropped, so it must be kept until the system call
    /// has completed.
    ///
    /// # Errors
    ///
    /// Fails if the range is not entirely in RAM.
    pub(crate) fn writable_host_range(
        &self,
        address: GuestAddress,
        size: ByteSize,
    ) -> Result<WritableHostRange<'_>, MemoryError> {
        self.access(address, size, |region, offset| {
            let range = HostRange::new(&region.mapping, offset, size)?;
            Some(WritableHostRange::new(range, offset, &region.written))
        })
    }
}

/// The size and the alignment of atomically accessed numbers.
const U16: ByteSize = ByteSize::from_bytes(2);

/// Checks the alignment of the address of a 16-bit atomic number. Regions are page-aligned in the
/// guest and in Kiln, so the alignment of an address is the same in both.
fn check_u16_alignment(address: GuestAddress) -> Result<(), MemoryError> {
    if address.is_aligned_to(U16) {
        Ok(())
    } else {
        Err(MemoryError::Misaligned {
            address,
            alignment: U16,
        })
    }
}
