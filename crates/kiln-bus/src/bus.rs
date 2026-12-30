//! The bus and the interface of its devices.

use std::fmt::Debug;
use std::sync::{Arc, PoisonError, RwLock};

use thiserror::Error;

/// A device with registers in an address space.
///
/// Several vCPUs can access a device at the same time. The guest controls every offset, length and
/// value, but no access extends beyond the range of the device.
pub trait BusDevice: Debug + Send + Sync {
    /// Reads from an offset. All bits of `data` are set in advance, and keep this value unless the
    /// device overwrites them.
    fn read(&self, offset: u64, data: &mut [u8]);

    /// Writes to an offset.
    fn write(&self, offset: u64, data: &[u8]);
}

/// The address range of a device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BusRange {
    /// The first address.
    pub start: u64,
    /// The number of addresses.
    pub size: u64,
}

impl BusRange {
    /// Returns the last address, or `None` if the range is empty or exceeds the address space.
    fn last(self) -> Option<u64> {
        self.start.checked_add(self.size.checked_sub(1)?)
    }
}

/// Error of a device that cannot be added to a bus.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum BusError {
    /// The range is empty or exceeds the address space.
    #[error("invalid address range: {:#x} addresses from {:#x}", range.size, range.start)]
    InvalidRange {
        /// The range.
        range: BusRange,
    },
    /// The range overlaps that of another device.
    #[error("the address range at {:#x} overlaps the device at {:#x}", range.start, other.start)]
    Overlap {
        /// The requested range.
        range: BusRange,
        /// The range of the other device.
        other: BusRange,
    },
}

/// The devices of one address space.
#[derive(Debug, Default)]
pub struct Bus {
    /// The devices, sorted by address. The lock is not held during calls to a device, so a slow
    /// device does not block the others.
    slots: RwLock<Vec<Slot>>,
}

/// A device and its addresses.
#[derive(Clone, Debug)]
struct Slot {
    /// The first address.
    first: u64,
    /// The last address.
    last: u64,
    /// The device.
    device: Arc<dyn BusDevice>,
}

impl Bus {
    /// Adds a device.
    ///
    /// # Errors
    ///
    /// Fails if the range is invalid or overlaps that of another device.
    pub fn insert(&self, range: BusRange, device: Arc<dyn BusDevice>) -> Result<(), BusError> {
        let last = range.last().ok_or(BusError::InvalidRange { range })?;
        let mut slots = self.slots.write().unwrap_or_else(PoisonError::into_inner);
        let position = slots.partition_point(|slot| slot.last < range.start);
        if let Some(other) = slots.get(position).filter(|slot| slot.first <= last) {
            let other = BusRange {
                start: other.first,
                size: other.last.abs_diff(other.first).saturating_add(1),
            };
            return Err(BusError::Overlap { range, other });
        }
        let first = range.start;
        slots.insert(
            position,
            Slot {
                first,
                last,
                device,
            },
        );
        Ok(())
    }

    /// Removes and returns the device whose range starts at this address.
    pub fn remove(&self, start: u64) -> Option<Arc<dyn BusDevice>> {
        let mut slots = self.slots.write().unwrap_or_else(PoisonError::into_inner);
        let position = slots.iter().position(|slot| slot.first == start)?;
        Some(slots.remove(position).device)
    }

    /// Reads from the device at an address. Without a device there, all bits of the result are set,
    /// as on a physical bus.
    pub fn read(&self, address: u64, data: &mut [u8]) {
        data.fill(0xff);
        if let Some((device, offset)) = self.find(address, data.len()) {
            device.read(offset, data);
        }
    }

    /// Writes to the device at an address. Without a device there, the write is ignored.
    pub fn write(&self, address: u64, data: &[u8]) {
        if let Some((device, offset)) = self.find(address, data.len()) {
            device.write(offset, data);
        }
    }

    /// Returns the device whose range contains the entire access, and the offset in its range.
    fn find(&self, address: u64, length: usize) -> Option<(Arc<dyn BusDevice>, u64)> {
        let length = u64::try_from(length).ok()?;
        let last = address.checked_add(length.checked_sub(1)?)?;
        let slots = self.slots.read().unwrap_or_else(PoisonError::into_inner);
        let slot = slots.get(slots.partition_point(|slot| slot.last < address))?;
        let offset = address.checked_sub(slot.first)?;
        (last <= slot.last).then(|| (Arc::clone(&slot.device), offset))
    }
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use proptest::prelude::*;

    use super::*;

    /// A device that returns its number on reads, and records all writes.
    #[derive(Debug, Default)]
    struct Numbered {
        number: u8,
        written: Mutex<Vec<(u64, Vec<u8>)>>,
    }

    impl Numbered {
        fn new(number: u8) -> Arc<Self> {
            Arc::new(Self {
                number,
                ..Self::default()
            })
        }
    }

    impl BusDevice for Numbered {
        fn read(&self, _offset: u64, data: &mut [u8]) {
            data.fill(self.number);
        }

        fn write(&self, offset: u64, data: &[u8]) {
            self.written.lock().unwrap().push((offset, data.to_vec()));
        }
    }

    fn range(start: u64, size: u64) -> BusRange {
        BusRange { start, size }
    }

    #[test]
    fn a_device_sees_offsets_into_its_range() {
        let bus = Bus::default();
        let device = Numbered::new(7);
        bus.insert(range(0x3f8, 8), device.clone()).unwrap();
        bus.write(0x3fd, &[1, 2]);
        bus.write(0x3ff, &[3, 4]);
        bus.write(0x3f7, &[5]);
        bus.write(0x3f8, &[]);
        assert_eq!(*device.written.lock().unwrap(), [(5, vec![1, 2])]);
    }

    #[test]
    fn where_no_device_is_all_bits_are_set() {
        let bus = Bus::default();
        bus.insert(range(4, 4), Numbered::new(7)).unwrap();
        let read = |address, length| {
            let mut data = vec![0; length];
            bus.read(address, &mut data);
            data
        };
        assert_eq!(read(4, 4), [7; 4]);
        assert_eq!(read(3, 1), [0xff]);
        assert_eq!(read(6, 4), [0xff; 4]);
        assert_eq!(read(u64::MAX, 2), [0xff; 2]);
        assert!(bus.remove(5).is_none());
        assert!(bus.remove(4).is_some());
        assert_eq!(read(4, 4), [0xff; 4]);
    }

    #[test]
    fn ranges_that_make_no_sense_are_refused() {
        let bus = Bus::default();
        for bad in [range(5, 0), range(u64::MAX, 2)] {
            let refused = bus.insert(bad, Numbered::new(1));
            assert_eq!(refused, Err(BusError::InvalidRange { range: bad }));
        }
        bus.insert(range(u64::MAX, 1), Numbered::new(1)).unwrap();
        // An access beyond the last address does not reach the device there.
        let mut data = [0; 2];
        bus.read(u64::MAX, &mut data);
        assert_eq!(data, [0xff; 2]);
    }

    proptest! {
        /// Compares the bus with a table of the owner of each address.
        #[test]
        fn every_address_has_the_device_that_came_first(
            ranges in prop::collection::vec((0_u64..60, 1_u64..12), 1..12),
        ) {
            let bus = Bus::default();
            let mut owners = [0xff_u8; 80];
            for (number, (start, size)) in (0_u8..).zip(ranges) {
                let addresses = usize::try_from(start)?..usize::try_from(start + size)?;
                let is_free = owners[addresses.clone()].iter().all(|owner| *owner == 0xff);
                let inserted = bus.insert(range(start, size), Numbered::new(number));
                prop_assert_eq!(inserted.is_ok(), is_free);
                if is_free {
                    owners[addresses].fill(number);
                }
            }
            for (address, owner) in (0_u64..).zip(owners) {
                let mut data = [0];
                bus.read(address, &mut data);
                prop_assert_eq!(data[0], owner);
            }
        }
    }
}
