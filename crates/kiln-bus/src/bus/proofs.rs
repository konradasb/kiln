//! Proofs that a guest reaches a device only at its own addresses.

use std::mem::ManuallyDrop;

use super::*;

/// The number of devices on the bus. The proofs do not cover more, for which the binary search
/// takes more steps.
const DEVICE_COUNT: usize = 3;

/// A device that nobody calls.
#[derive(Debug)]
struct Silent;

impl BusDevice for Silent {
    fn read(&self, _offset: u64, _data: &mut [u8]) {}

    fn write(&self, _offset: u64, _data: &[u8]) {}
}

/// Returns whether the devices are in ascending order and share no address.
fn is_valid(slots: &[Slot]) -> bool {
    let is_ascending = slots.windows(2).all(|pair| pair[0].last < pair[1].first);
    is_ascending && slots.iter().all(|slot| slot.first <= slot.last)
}

/// Returns a bus with devices at any valid addresses.
fn any_bus() -> ManuallyDrop<Bus> {
    let mut slots = Vec::with_capacity(DEVICE_COUNT + 1);
    for _ in 0..DEVICE_COUNT {
        slots.push(Slot {
            first: kani::any(),
            last: kani::any(),
            device: Arc::new(Silent),
        });
    }
    // `an_added_device_shares_no_address` proves that `Bus::insert` preserves this order, and a
    // removal cannot violate it.
    kani::assume(is_valid(&slots));
    ManuallyDrop::new(Bus {
        slots: RwLock::new(slots),
    })
}

/// An access goes to the device whose range contains all of its addresses, with the offset in this
/// range, or to no device.
#[kani::proof]
#[kani::unwind(5)]
fn an_access_stays_in_the_range_of_its_device() {
    let bus = any_bus();
    let address: u64 = kani::any();
    let length: usize = kani::any();
    let found = ManuallyDrop::new(bus.find(address, length));

    let slots = bus.slots.read().unwrap();
    let last = (length as u64).checked_sub(1);
    let last = last.and_then(|last| address.checked_add(last));
    let expected = slots.iter().find(|slot| {
        let is_inside = |address| slot.first <= address && address <= slot.last;
        last.is_some_and(|last| is_inside(address) && is_inside(last))
    });
    assert_eq!(found.is_some(), expected.is_some());
    if let (Some((device, offset)), Some(slot)) = (&*found, expected) {
        assert!(Arc::ptr_eq(device, &slot.device));
        assert_eq!(slot.first + offset, address);
    }
    kani::cover!(expected.is_some() && length > 1, "an access to a device");
    kani::cover!(
        last.is_none() && length > 0,
        "an access beyond the last address"
    );
}

/// A device is added if its range is valid and free. Otherwise the bus does not change.
///
/// The default solver requires more than 4 GiB of memory for this proof.
#[kani::proof]
#[kani::unwind(5)]
#[kani::solver(minisat)]
fn an_added_device_shares_no_address() {
    let bus = any_bus();
    let range = BusRange {
        start: kani::any(),
        size: kani::any(),
    };
    let is_free = range.last().is_some_and(|last| {
        let slots = bus.slots.read().unwrap();
        slots
            .iter()
            .all(|slot| last < slot.first || slot.last < range.start)
    });
    let added = bus.insert(range, Arc::new(Silent));
    assert_eq!(added.is_ok(), is_free);
    let slots = bus.slots.read().unwrap();
    assert!(is_valid(&slots));
    assert_eq!(slots.len(), DEVICE_COUNT + usize::from(is_free));
    kani::cover!(is_free, "an added device");
    kani::cover!(added.is_err() && range.last().is_some(), "an overlap");
}
