//! The registers for the hotplug of PCI devices.
//!
//! The VMM reports new devices and requests removals with an interrupt. The ACPI code of the guest
//! then reads the affected slots, and notifies the PCI driver. After the driver has released a
//! device, the ACPI code writes its slot to the eject register, and the VMM removes the device.
//!
//! A guest can also eject a device without a request. The VMM decides what happens then, so the
//! controller only collects the slots.

use std::fmt::Debug;
use std::sync::{Mutex, MutexGuard, PoisonError};

use kiln_bus::{BusDevice, BusRange};
use serde::{Deserialize, Serialize};

use crate::InterruptLine;
use crate::registers::{self, ByteRegisters};

/// The receiver of ejected devices. A vCPU thread calls it, so it must not wait for a vCPU.
pub trait EjectObserver: Debug + Send + Sync {
    /// The guest has ejected the first device since the last [`SlotController::take_ejected`].
    fn device_ejected(&self);
}

/// A set of PCI slots, as a bit for each slot number.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct SlotSet(u32);

impl SlotSet {
    /// The number of slots.
    pub const CAPACITY: u8 = 32;

    /// Returns whether the set has no slots.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns whether the set contains the slot.
    #[must_use]
    pub fn contains(self, slot: u8) -> bool {
        self.0 & bit_of(slot) != 0
    }

    /// Returns the numbers of the slots, in ascending order.
    pub fn iter(self) -> impl Iterator<Item = u8> {
        (0..Self::CAPACITY).filter(move |slot| self.contains(*slot))
    }

    /// Adds a slot.
    fn insert(&mut self, slot: u8) {
        self.0 |= bit_of(slot);
    }

    /// Removes a slot.
    fn remove(&mut self, slot: u8) {
        self.0 &= !bit_of(slot);
    }

    /// Returns the byte at this index of the register for the set, and removes its slots.
    fn take_byte(&mut self, index: usize) -> u8 {
        let mut bytes = self.0.to_le_bytes();
        let taken = bytes.get_mut(index).map(std::mem::take);
        self.0 = u32::from_le_bytes(bytes);
        taken.unwrap_or(0)
    }

    /// Adds the slots in the byte at this index of the register for the set.
    fn insert_byte(&mut self, index: usize, value: u8) {
        let mut bytes = [0; 4];
        if let Some(byte) = bytes.get_mut(index) {
            *byte = value;
        }
        self.0 |= u32::from_le_bytes(bytes);
    }
}

/// Returns the bit of a slot, or no bit if the number is out of range.
fn bit_of(slot: u8) -> u32 {
    1_u32.checked_shl(slot.into()).unwrap_or(0)
}

/// The state of a [`SlotController`].
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SlotControllerState {
    /// The slots with a new device that the guest has not read yet.
    inserted: SlotSet,
    /// The slots with a requested removal that the guest has not read yet.
    requested: SlotSet,
    /// The slots with a requested removal whose device the guest has not ejected yet, and those
    /// with an ejected device that was too busy for its removal.
    leaving: SlotSet,
    /// The slots that the guest has ejected, but whose device still exists.
    ejected: SlotSet,
}

/// The hotplug registers.
#[derive(Debug)]
pub struct SlotController {
    /// The slots with pending events.
    state: Mutex<SlotControllerState>,
    /// The interrupt line for new events.
    line: Box<dyn InterruptLine>,
    /// The receiver of ejected devices.
    observer: Box<dyn EjectObserver>,
}

impl SlotController {
    /// The I/O ports of all registers on x86-64.
    pub const PORTS: BusRange = Self::at(0x610);

    /// The offset of the register with new devices. A read clears it.
    pub const INSERTED: u64 = 0;

    /// The offset of the register with requested removals. A read clears it.
    pub const REQUESTED: u64 = 4;

    /// The offset of the eject register. The guest writes the bits of the slots to it.
    pub const EJECT: u64 = 8;

    /// Returns the address range of registers at this address.
    #[must_use]
    pub const fn at(start: u64) -> BusRange {
        BusRange { start, size: 12 }
    }

    /// Returns registers with this state. The caller must call [`Self::interrupt_again`] after a
    /// restore, once the interrupt controller has its state.
    #[must_use]
    pub fn new(
        state: SlotControllerState,
        line: Box<dyn InterruptLine>,
        observer: Box<dyn EjectObserver>,
    ) -> Self {
        Self {
            state: Mutex::new(state),
            line,
            observer,
        }
    }

    /// Reports a new device to the guest.
    pub fn report_insertion(&self, slot: u8) {
        self.state().inserted.insert(slot);
        self.line.raise();
    }

    /// Requests the guest to release a device. A repeated request notifies the guest again.
    pub fn request_removal(&self, slot: u8) {
        let mut state = self.state();
        state.requested.insert(slot);
        state.leaving.insert(slot);
        drop(state);
        self.line.raise();
    }

    /// Returns the slots with a requested removal or an ejection whose device still exists.
    #[must_use]
    pub fn leaving(&self) -> SlotSet {
        let state = self.state();
        SlotSet(state.leaving.0 | state.ejected.0)
    }

    /// Returns the slots that the guest has ejected since the last call.
    #[must_use]
    pub fn take_ejected(&self) -> SlotSet {
        std::mem::take(&mut self.state().ejected)
    }

    /// Returns ejected slots to the controller, because their devices stay for a while. The caller
    /// must call [`Self::take_ejected`] again later: until then, the observer learns of no further
    /// ejection.
    pub fn defer_ejected(&self, slots: impl IntoIterator<Item = u8>) {
        let mut state = self.state();
        for slot in slots {
            state.ejected.insert(slot);
        }
    }

    /// Records that the device of an ejected slot stays, because it is busy. [`Self::leaving`] then
    /// contains the slot, and the observer still learns of further ejections.
    pub fn keep_leaving(&self, slot: u8) {
        self.state().leaving.insert(slot);
    }

    /// Discards all events of a slot, whose device has been removed.
    pub fn forget(&self, slot: u8) {
        let SlotControllerState {
            inserted,
            requested,
            leaving,
            ejected,
        } = &mut *self.state();
        for set in [inserted, requested, leaving, ejected] {
            set.remove(slot);
        }
    }

    /// Discards all events for a new guest, which detects its devices itself.
    pub fn reset(&self) {
        *self.state() = SlotControllerState::default();
    }

    /// Returns the state for a snapshot.
    #[must_use]
    pub fn saved_state(&self) -> SlotControllerState {
        self.state().clone()
    }

    /// Reports the pending events again after a restore.
    pub fn interrupt_again(&self) {
        let state = self.saved_state();
        if !state.inserted.is_empty() || !state.requested.is_empty() {
            self.line.raise();
        }
        if !state.ejected.is_empty() {
            self.observer.device_ejected();
        }
    }

    /// Locks the state. No thread panics while it holds the lock.
    fn state(&self) -> MutexGuard<'_, SlotControllerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Returns the offset of the register that contains this offset, and the index of the byte in the
/// register.
fn register_at(offset: u64) -> (u64, usize) {
    let index = offset % 4;
    // The index is less than four.
    (
        offset.saturating_sub(index),
        usize::try_from(index).unwrap_or(0),
    )
}

impl ByteRegisters for SlotController {
    fn read_register(&self, offset: u64) -> u8 {
        let (register, index) = register_at(offset);
        let mut state = self.state();
        match register {
            Self::INSERTED => state.inserted.take_byte(index),
            Self::REQUESTED => state.requested.take_byte(index),
            _ => 0,
        }
    }

    fn write_register(&self, offset: u64, value: u8) {
        let (register, index) = register_at(offset);
        if register != Self::EJECT || value == 0 {
            return;
        }
        let mut state = self.state();
        let is_first = state.ejected.is_empty();
        state.ejected.insert_byte(index, value);
        drop(state);
        // A guest that repeats the write does not cause more events.
        if is_first {
            self.observer.device_ejected();
        }
    }
}

impl BusDevice for SlotController {
    fn read(&self, offset: u64, data: &mut [u8]) {
        registers::read(self, offset, data);
    }

    fn write(&self, offset: u64, data: &[u8]) {
        registers::write(self, offset, data);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use proptest::prelude::*;

    use super::*;

    /// Counts interrupts or ejections.
    #[derive(Clone, Debug, Default)]
    struct Count(Arc<AtomicU32>);

    impl Count {
        fn get(&self) -> u32 {
            self.0.load(Ordering::Relaxed)
        }
    }

    impl InterruptLine for Count {
        fn raise(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl EjectObserver for Count {
        fn device_ejected(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// A controller with its interrupts and ejections.
    fn controller(state: SlotControllerState) -> (SlotController, Count, Count) {
        let (interrupts, ejections) = (Count::default(), Count::default());
        let controller = SlotController::new(
            state,
            Box::new(interrupts.clone()),
            Box::new(ejections.clone()),
        );
        (controller, interrupts, ejections)
    }

    fn read(controller: &SlotController, register: u64) -> u32 {
        let mut data = [0xff; 4];
        controller.read(register, &mut data);
        u32::from_le_bytes(data)
    }

    fn eject(controller: &SlotController, slots: u32) {
        controller.write(SlotController::EJECT, &slots.to_le_bytes());
    }

    #[test]
    fn the_guest_reads_each_event_once() {
        let (controller, interrupts, _) = controller(SlotControllerState::default());
        controller.report_insertion(3);
        controller.report_insertion(31);
        controller.request_removal(9);
        assert_eq!(interrupts.get(), 3);
        assert_eq!(
            read(&controller, SlotController::INSERTED),
            1 << 3 | 1 << 31
        );
        assert_eq!(read(&controller, SlotController::REQUESTED), 1 << 9);
        assert_eq!(read(&controller, SlotController::INSERTED), 0);
        assert_eq!(read(&controller, SlotController::REQUESTED), 0);
        // The request remains until the ejection, and can be repeated.
        assert!(controller.leaving().contains(9));
        controller.request_removal(9);
        assert_eq!(read(&controller, SlotController::REQUESTED), 1 << 9);
    }

    #[test]
    fn repeated_ejections_cause_one_event() {
        let (controller, _, ejections) = controller(SlotControllerState::default());
        for _ in 0..1000 {
            eject(&controller, 1 << 4);
        }
        eject(&controller, 1 << 20);
        assert_eq!(ejections.get(), 1);
        assert!(controller.take_ejected().iter().eq([4, 20]));
        assert!(controller.take_ejected().is_empty());
        eject(&controller, 1 << 4);
        assert_eq!(ejections.get(), 2);
    }

    #[test]
    fn deferred_ejections_are_taken_later() {
        let (controller, ..) = controller(SlotControllerState::default());
        eject(&controller, 1 << 4);
        let taken = controller.take_ejected();
        controller.defer_ejected(taken.iter());
        eject(&controller, 1 << 20);
        assert!(controller.take_ejected().iter().eq([4, 20]));
        assert!(controller.take_ejected().is_empty());
    }

    #[test]
    fn a_busy_device_that_was_ejected_is_leaving() {
        let (controller, interrupts, ejections) = controller(SlotControllerState::default());
        eject(&controller, 1 << 4);
        assert!(controller.take_ejected().contains(4));
        assert!(controller.leaving().is_empty());
        controller.keep_leaving(4);
        assert!(controller.leaving().iter().eq([4]));
        // The guest is not asked for a device that it has ejected already.
        assert_eq!(read(&controller, SlotController::REQUESTED), 0);
        assert_eq!(interrupts.get(), 0);
        eject(&controller, 1 << 20);
        assert_eq!(ejections.get(), 2);
    }

    #[test]
    fn pending_events_survive_a_restore() {
        let (before, ..) = controller(SlotControllerState::default());
        before.report_insertion(7);
        eject(&before, 1 << 2);
        let (after, interrupts, ejections) = controller(before.saved_state());
        after.interrupt_again();
        assert_eq!((interrupts.get(), ejections.get()), (1, 1));
        assert_eq!(read(&after, SlotController::INSERTED), 1 << 7);
        assert!(after.take_ejected().contains(2));
    }

    #[test]
    fn a_removed_device_leaves_no_events() {
        let (controller, ..) = controller(SlotControllerState::default());
        controller.report_insertion(5);
        controller.request_removal(5);
        eject(&controller, 1 << 5);
        controller.forget(5);
        assert_eq!(controller.saved_state(), SlotControllerState::default());
    }

    proptest! {
        #[test]
        fn every_access_is_safe(
            accesses in prop::collection::vec((0_u64..16, prop::collection::vec(any::<u8>(), 0..9), any::<bool>()), 0..50),
        ) {
            let (controller, ..) = controller(SlotControllerState::default());
            controller.report_insertion(1);
            for (offset, mut data, is_write) in accesses {
                if is_write {
                    controller.write(offset, &data);
                } else {
                    controller.read(offset, &mut data);
                }
            }
            controller.report_insertion(8);
            prop_assert_eq!(read(&controller, SlotController::INSERTED) & 1 << 8, 1 << 8);
        }
    }
}
