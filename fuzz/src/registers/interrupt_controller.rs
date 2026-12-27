//! The part of the interrupt controller that Kiln emulates.
//!
//! On x86-64, that is the I/O APIC. KVM emulates the complete GIC of an aarch64 machine, so a guest
//! that accesses its addresses here finds no device.

use std::sync::Arc;

use kiln_bus::Bus;
use kiln_interrupts::InterruptRouter;
#[cfg(target_arch = "x86_64")]
use kiln_interrupts::{IoApic, IoApicState};

/// The first address of the interrupt controller.
#[cfg(target_arch = "x86_64")]
pub(super) const START: u64 = IoApic::ADDRESSES.start;

/// The first address of the interrupt controller.
#[cfg(target_arch = "aarch64")]
pub(super) const START: u64 = 0x0800_0000;

/// The emulated part of the interrupt controller.
pub(super) struct InterruptController {
    /// The I/O APIC, which is `None` only during a restore.
    #[cfg(target_arch = "x86_64")]
    io_apic: Option<Arc<IoApic>>,
}

#[cfg(target_arch = "x86_64")]
impl InterruptController {
    /// Adds a new interrupt controller to the address space.
    pub(super) fn new(interrupts: &Arc<InterruptRouter>, addresses: &Bus) -> Self {
        let mut controller = Self { io_apic: None };
        controller.add(interrupts, addresses, &IoApicState::default());
        controller
    }

    /// Adds an I/O APIC with this state.
    fn add(&mut self, interrupts: &Arc<InterruptRouter>, addresses: &Bus, state: &IoApicState) {
        let io_apic = Arc::new(IoApic::new(interrupts, state).unwrap());
        self.io_apic = Some(Arc::clone(&io_apic));
        addresses.insert(IoApic::ADDRESSES, io_apic).unwrap();
    }

    /// Returns the addresses of the registers that a restore must preserve: the index register and
    /// the selected register.
    pub(super) fn preserved_registers() -> impl Iterator<Item = u64> {
        [START, START + 0x10].into_iter()
    }

    /// Replaces the interrupt controller by a restored one.
    pub(super) fn restore(&mut self, interrupts: &Arc<InterruptRouter>, addresses: &Bus) {
        addresses.remove(IoApic::ADDRESSES.start);
        let state = self.io_apic.take().unwrap().state();
        // The old device no longer exists, so its interrupt lines are free.
        self.add(interrupts, addresses, &state);
    }
}

#[cfg(target_arch = "aarch64")]
impl InterruptController {
    /// Adds nothing to the address space.
    pub(super) fn new(_interrupts: &Arc<InterruptRouter>, _addresses: &Bus) -> Self {
        Self {}
    }

    /// Returns no addresses.
    pub(super) fn preserved_registers() -> impl Iterator<Item = u64> {
        std::iter::empty()
    }

    /// Does nothing.
    #[expect(clippy::unused_self, reason = "the I/O APIC of x86-64 has a state")]
    pub(super) fn restore(&mut self, _interrupts: &Arc<InterruptRouter>, _addresses: &Bus) {}
}
