//! Tests of the hotplug registers of the vCPUs.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use proptest::prelude::*;

use super::*;

/// Counts interrupts or removals.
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

impl RemovalObserver for Count {
    fn vcpu_released(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// A controller with its interrupts and removals.
fn controller(state: ProcessorControllerState) -> (ProcessorController, Count, Count) {
    let (interrupts, removals) = (Count::default(), Count::default());
    let controller = ProcessorController::new(
        state,
        Box::new(interrupts.clone()),
        Box::new(removals.clone()),
    );
    (controller, interrupts, removals)
}

/// Returns the registers of the first four vCPUs.
fn read(controller: &ProcessorController) -> [u8; 4] {
    let mut data = [0xff; 4];
    controller.read(0, &mut data);
    data
}

#[test]
fn the_guest_reads_additional_vcpus_and_removals() {
    let (controller, interrupts, removals) = controller(ProcessorControllerState::at_boot(1, 4));
    assert_eq!(read(&controller), [1, 0, 0, 0]);
    controller.request(3);
    assert_eq!(read(&controller), [1, 3, 3, 0]);
    controller.write(1, &[ProcessorController::ADDED; 2]);
    assert_eq!(read(&controller), [1, 1, 1, 0]);
    controller.request(2);
    assert_eq!(read(&controller), [1, 1, 5, 0]);
    controller.write(2, &[ProcessorController::REQUESTED]);
    // The guest uses the vCPU until it releases it.
    assert_eq!(
        (read(&controller), controller.usable_count()),
        ([1, 1, 1, 0], 3)
    );
    assert_eq!(removals.get(), 0);
    controller.write(2, &[ProcessorController::RELEASE]);
    assert_eq!((read(&controller), removals.get()), ([1, 1, 0, 0], 1));
    assert!(controller.is_usable(1) && !controller.is_usable(2));
    assert_eq!(interrupts.get(), 2);
}

#[test]
fn only_requested_vcpus_can_be_released() {
    let (controller, _, removals) = controller(ProcessorControllerState::at_boot(4, 4));
    for _ in 0..100 {
        controller.write(0, &[ProcessorController::RELEASE; 4]);
    }
    assert_eq!((controller.usable_count(), removals.get()), (4, 0));
    controller.request(3);
    for _ in 0..100 {
        controller.write(0, &[ProcessorController::RELEASE; 4]);
    }
    assert_eq!((controller.usable_count(), removals.get()), (3, 1));
}

#[test]
fn a_withdrawn_removal_keeps_the_vcpu() {
    let (controller, interrupts, removals) = controller(ProcessorControllerState::at_boot(2, 2));
    // The guest has not read the request.
    controller.request(1);
    controller.request(2);
    assert_eq!(read(&controller)[..2], [1, 1]);
    // The guest has read the request, and releases the vCPU later.
    controller.request(1);
    controller.write(1, &[ProcessorController::REQUESTED]);
    controller.request(2);
    let before = interrupts.get();
    controller.write(1, &[ProcessorController::RELEASE]);
    assert_eq!((read(&controller)[1], interrupts.get()), (3, before + 1));
    // Only the first release has an effect.
    controller.write(1, &[ProcessorController::RELEASE]);
    assert_eq!((interrupts.get(), removals.get()), (before + 1, 0));
}

#[test]
fn a_removal_that_is_withdrawn_while_the_guest_reads_it_returns_the_vcpu() {
    let (controller, interrupts, removals) = controller(ProcessorControllerState::at_boot(2, 2));
    controller.request(1);
    // The guest reads the register, and clears the flag with a second access.
    assert_eq!(read(&controller)[1], 5);
    controller.request(2);
    controller.write(1, &[ProcessorController::REQUESTED]);
    let before = interrupts.get();
    controller.write(1, &[ProcessorController::RELEASE]);
    // The guest has released the vCPU, and is told that it can use it again.
    assert_eq!((read(&controller)[1], interrupts.get()), (3, before + 1));
    assert_eq!(removals.get(), 0);
}

#[test]
fn a_reboot_completes_a_request() {
    let (controller, ..) = controller(ProcessorControllerState::at_boot(4, 4));
    controller.request(2);
    controller.reset();
    assert_eq!(read(&controller), [1, 1, 0, 0]);
}

#[test]
fn pending_events_survive_a_restore() {
    let (before, ..) = controller(ProcessorControllerState::at_boot(3, 4));
    before.request(2);
    let state = before.saved_state();
    assert!(state.is_of(2, 4));
    assert!(!state.is_of(3, 4) && !state.is_of(2, 3));
    let (after, interrupts, removals) = controller(state);
    after.interrupt_again();
    assert_eq!((read(&after), interrupts.get()), ([1, 1, 5, 0], 1));
    after.write(2, &[ProcessorController::RELEASE]);
    assert_eq!((after.usable_count(), removals.get()), (2, 1));
    let (idle, interrupts, _) = controller(after.saved_state());
    idle.interrupt_again();
    assert_eq!(interrupts.get(), 0);
}

proptest! {
    #[test]
    fn only_a_request_adds_vcpus(
        steps in prop::collection::vec((0_u64..12, any::<u8>(), prop::option::of(1_usize..=8)), 0..80),
    ) {
        let (controller, ..) = controller(ProcessorControllerState::at_boot(2, 8));
        let usable = || -> Vec<_> { (0..8).map(|index| controller.is_usable(index)).collect() };
        let mut count = 2;
        for (offset, value, request) in steps {
            let before = usable();
            if let Some(requested) = request {
                count = requested;
                controller.request(count);
            } else {
                controller.write(offset, &[value; 3]);
            }
            for (index, is_usable) in usable().into_iter().enumerate() {
                // Requested vCPUs are always usable, and others only until their release.
                prop_assert!(is_usable || index >= count);
                prop_assert!(!is_usable || index < count || before[index]);
            }
            controller.read(offset, &mut [0; 9]);
        }
        controller.write(0, &[ProcessorController::RELEASE; 8]);
        prop_assert_eq!(controller.usable_count(), count);
    }
}
