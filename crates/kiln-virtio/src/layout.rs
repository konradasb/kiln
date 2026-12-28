//! Memory layout of a split virtqueue.

use kiln_units::{ByteSize, GuestAddress};
use serde::{Deserialize, Serialize};

use crate::QueueError;
use crate::descriptor::DESCRIPTOR_SIZE;
use crate::memory::{GuestMemory, HostRange};

/// Size of a queue and guest physical addresses of its parts, chosen by the guest.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QueueLayout {
    /// Number of entries of each part.
    pub size: u16,
    /// Descriptor table.
    pub descriptors: GuestAddress,
    /// Available ring, in which the guest makes chains available.
    pub available: GuestAddress,
    /// Used ring, in which the device returns them.
    pub used: GuestAddress,
}

impl QueueLayout {
    /// Maximum number of entries of a queue.
    pub const MAX_SIZE: u16 = 1 << 15;

    /// Checks that the size is a power of two, and that all parts are aligned and in RAM.
    pub(crate) fn check(&self, memory: &GuestMemory) -> Result<(), QueueError> {
        self.host_ranges(memory).map(drop)
    }

    /// Returns the locations of the descriptor table, the available ring and the used ring in this
    /// process, for a device that is implemented outside it.
    ///
    /// # Errors
    ///
    /// Fails if the size is not a power of two, or if a part is misaligned or not in RAM.
    pub fn host_ranges<'a>(
        &self,
        memory: &'a GuestMemory,
    ) -> Result<[HostRange<'a>; 3], QueueError> {
        if !self.size.is_power_of_two() {
            return Err(QueueError::InvalidSize { size: self.size });
        }
        let entries = u64::from(self.size);
        let ring = |entry_size: u64| 6_u64.saturating_add(entries.saturating_mul(entry_size));
        let parts = [
            (
                self.descriptors,
                16,
                entries.saturating_mul(DESCRIPTOR_SIZE),
            ),
            (self.available, 2, ring(2)),
            (self.used, 4, ring(8)),
        ];
        let host_range = |(address, alignment, size): (GuestAddress, u64, u64)| {
            if !address.is_aligned_to(ByteSize::from_bytes(alignment)) {
                return Err(QueueError::Misaligned { address, alignment });
            }
            Ok(memory.host_range(address, ByteSize::from_bytes(size))?)
        };
        let [descriptors, available, used] = parts;
        Ok([
            host_range(descriptors)?,
            host_range(available)?,
            host_range(used)?,
        ])
    }

    /// Returns the address of the flags with which the guest disables interrupts.
    pub(crate) fn available_flags(&self) -> GuestAddress {
        self.available
    }

    /// Returns the address of the available index.
    pub(crate) fn available_index(&self) -> GuestAddress {
        at(self.available, 1, 2)
    }

    /// Returns the address of the available-ring entry for a position.
    pub(crate) fn available_entry(&self, position: u16) -> GuestAddress {
        at(at(self.available, 2, 2), self.slot(position), 2)
    }

    /// Returns the address of `used_event`, the used position for which the guest requests an
    /// interrupt.
    pub(crate) fn used_event(&self) -> GuestAddress {
        at(at(self.available, 2, 2), self.size, 2)
    }

    /// Returns the address of the flags with which the device disables notifications.
    pub(crate) fn used_flags(&self) -> GuestAddress {
        self.used
    }

    /// Returns the address of the used index.
    pub(crate) fn used_index(&self) -> GuestAddress {
        at(self.used, 1, 2)
    }

    /// Returns the address of the used-ring entry for a position.
    pub(crate) fn used_entry(&self, position: u16) -> GuestAddress {
        at(at(self.used, 2, 2), self.slot(position), 8)
    }

    /// Returns the address of `avail_event`, the available position for which the device requests a
    /// notification.
    pub(crate) fn available_event(&self) -> GuestAddress {
        at(at(self.used, 2, 2), self.size, 8)
    }

    /// Returns the ring index of a position. Positions increase monotonically, modulo 2^16.
    fn slot(&self, position: u16) -> u16 {
        position & self.size.saturating_sub(1)
    }
}

/// Returns the address of a table entry. The address saturates at `u64::MAX`, which is never in
/// RAM, so an access there fails.
pub(crate) fn at(start: GuestAddress, index: u16, entry_size: u64) -> GuestAddress {
    let offset = u64::from(index).saturating_mul(entry_size);
    GuestAddress::new(start.as_u64().saturating_add(offset))
}

#[cfg(kani)]
mod proofs;
