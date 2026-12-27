//! The interrupt line of a platform device.

use kiln_devices::InterruptLine;
#[cfg(target_arch = "x86_64")]
use kiln_interrupts::InterruptSignal as Signal;
#[cfg(target_arch = "aarch64")]
use kiln_interrupts::PinSignal as Signal;

/// An edge-triggered input line of the interrupt controller, for a device that is not on the PCI
/// bus.
#[derive(Debug)]
pub(super) struct InterruptInput(pub(super) Signal);

impl InterruptLine for InterruptInput {
    fn raise(&self) {
        self.0.raise();
    }
}
