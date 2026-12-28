//! A descriptor chain, which carries one request of the guest.

use kiln_units::{ByteSize, GuestAddress};
use zerocopy::{FromBytes, Immutable, IntoBytes};

use crate::QueueError;
use crate::memory::GuestMemory;

/// The source of zeros for [`Buffers::clear`].
const ZEROS: [u8; 4096] = [0; 4096];

/// A buffer in guest memory. Its address is not validated.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Buffer {
    /// Guest physical address of the first byte.
    pub address: GuestAddress,
    /// Size of the buffer.
    pub size: ByteSize,
}

/// A chain taken from a queue: device-readable buffers, followed by device-writable buffers. Every
/// chain must be returned with [`Queue::complete`](crate::Queue::complete), even if the request is
/// invalid. Otherwise the guest waits for the request forever.
#[derive(Debug)]
#[must_use = "the guest waits until the chain is completed"]
pub struct Chain {
    /// Index of the first descriptor, which identifies the chain to the guest.
    pub(crate) head: u16,
    /// The non-empty buffers, device-readable ones first.
    pub(crate) buffers: Vec<Buffer>,
    /// Number of device-readable buffers.
    pub(crate) readable: usize,
}

impl Chain {
    /// Returns the device-readable buffers.
    #[must_use]
    pub fn readable(&self) -> Buffers<'_> {
        Buffers::new(self.buffers.get(..self.readable).unwrap_or_default())
    }

    /// Returns the device-writable buffers.
    #[must_use]
    pub fn writable(&self) -> Buffers<'_> {
        Buffers::new(self.buffers.get(self.readable..).unwrap_or_default())
    }
}

/// A byte sequence spread over several buffers. The guest chooses the buffer boundaries, so a
/// device must not depend on them.
#[derive(Clone, Copy, Debug)]
pub struct Buffers<'chain> {
    /// The buffers. The first and the last may be used only partially.
    list: &'chain [Buffer],
    /// Number of bytes to skip in the first buffer.
    skipped: ByteSize,
    /// Total number of bytes.
    size: ByteSize,
}

impl<'chain> Buffers<'chain> {
    /// Returns all bytes of `buffers`.
    fn new(buffers: &'chain [Buffer]) -> Self {
        let sizes = buffers.iter().map(|buffer| buffer.size.as_u64());
        Self {
            list: buffers,
            skipped: ByteSize::ZERO,
            size: ByteSize::from_bytes(sizes.fold(0, u64::saturating_add)),
        }
    }

    /// Returns the total number of bytes.
    #[must_use]
    pub fn size(&self) -> ByteSize {
        self.size
    }

    /// Splits `size` bytes off the front.
    ///
    /// # Errors
    ///
    /// Fails, and leaves the buffers unchanged, if fewer bytes are left.
    pub fn take(&mut self, size: ByteSize) -> Result<Self, QueueError> {
        let left = self
            .size
            .checked_sub(size)
            .ok_or(QueueError::BuffersTooShort {
                needed: size,
                size: self.size,
            })?;
        let front = Self { size, ..*self };
        let mut skipped = self.skipped.checked_add(size).unwrap_or(self.size);
        while let Some((first, rest)) = self.list.split_first()
            && let Some(beyond) = skipped.checked_sub(first.size)
        {
            self.list = rest;
            skipped = beyond;
        }
        self.skipped = skipped;
        self.size = left;
        Ok(front)
    }

    /// Returns the contiguous parts of the sequence, in order.
    pub fn parts(self) -> impl Iterator<Item = Buffer> + 'chain {
        let mut skipped = self.skipped;
        let mut left = self.size;
        self.list.iter().map_while(move |buffer| {
            let skipped = std::mem::take(&mut skipped);
            let size = buffer.size.checked_sub(skipped)?.min(left);
            left = left.checked_sub(size)?;
            let address = buffer.address.as_u64().saturating_add(skipped.as_u64());
            (size > ByteSize::ZERO).then_some(Buffer {
                address: GuestAddress::new(address),
                size,
            })
        })
    }

    /// Splits a value off the front and copies it out of guest memory.
    ///
    /// # Errors
    ///
    /// Fails if too few bytes are left, or if they are not all in RAM.
    pub fn read<T: FromBytes + IntoBytes>(
        &mut self,
        memory: &GuestMemory,
    ) -> Result<T, QueueError> {
        let mut value = T::new_zeroed();
        self.read_bytes(memory, value.as_mut_bytes())?;
        Ok(value)
    }

    /// Splits `bytes.len()` bytes off the front and copies them out of guest memory.
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Self::read`].
    pub fn read_bytes(
        &mut self,
        memory: &GuestMemory,
        mut bytes: &mut [u8],
    ) -> Result<(), QueueError> {
        for part in self.take(ByteSize::from_usize(bytes.len()))?.parts() {
            // The parts have as many bytes in total as `bytes`.
            let Some((front, rest)) = bytes.split_at_mut_checked(part.size.as_usize()) else {
                break;
            };
            memory.read_bytes(part.address, front)?;
            bytes = rest;
        }
        Ok(())
    }

    /// Splits as many bytes off the front as `value` has, and copies the value there.
    ///
    /// # Errors
    ///
    /// Fails if too few bytes are left, or if they are not all in RAM.
    pub fn write<T: IntoBytes + Immutable + ?Sized>(
        &mut self,
        memory: &GuestMemory,
        value: &T,
    ) -> Result<(), QueueError> {
        let mut bytes = value.as_bytes();
        for part in self.take(ByteSize::from_usize(bytes.len()))?.parts() {
            // The parts have as many bytes in total as the value.
            let Some((front, rest)) = bytes.split_at_checked(part.size.as_usize()) else {
                break;
            };
            memory.write_bytes(part.address, front)?;
            bytes = rest;
        }
        Ok(())
    }

    /// Overwrites all bytes with zeros.
    ///
    /// # Errors
    ///
    /// Fails if the bytes are not all in RAM.
    pub fn clear(self, memory: &GuestMemory) -> Result<(), QueueError> {
        for part in self.parts() {
            let mut address = part.address.as_u64();
            let mut left = part.size;
            while left > ByteSize::ZERO {
                let size = left.min(ByteSize::from_usize(ZEROS.len()));
                let zeros = ZEROS.get(..size.as_usize()).unwrap_or_default();
                memory.write_bytes(GuestAddress::new(address), zeros)?;
                address = address.saturating_add(size.as_u64());
                left = left.checked_sub(size).unwrap_or(ByteSize::ZERO);
            }
        }
        Ok(())
    }
}

#[cfg(kani)]
mod proofs;

// The model in `tests/notification_model` includes this file without its unit tests.
#[cfg(test)]
#[cfg(not(loom))]
mod tests;
