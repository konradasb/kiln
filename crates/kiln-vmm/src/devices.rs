//! The device address spaces of the guest, as the vCPUs access them.

use std::sync::{Arc, OnceLock};

use kiln_bus::Bus;
use kiln_devices::PanicDevice;
use kiln_hypervisor::DeviceAccess;
use kiln_interrupts::LevelInterruptController;
use kiln_units::GuestAddress;

/// The two address spaces with devices, and the interrupt controller.
#[derive(Debug, Default)]
pub struct Devices {
    /// The MMIO devices.
    pub memory: Bus,
    /// The port I/O devices, which exist only on x86-64.
    pub ports: Bus,
    /// The interrupt controller for the pins of PCI devices, which exists only on x86-64.
    pub level_interrupts: OnceLock<Arc<dyn LevelInterruptController>>,
}

impl DeviceAccess for Devices {
    fn read_port(&self, port: u16, data: &mut [u8]) {
        self.ports.read(port.into(), data);
    }

    fn write_port(&self, port: u16, data: &[u8]) {
        self.ports.write(port.into(), data);
    }

    fn read_memory(&self, address: GuestAddress, data: &mut [u8]) {
        self.memory.read(address.as_u64(), data);
    }

    fn write_memory(&self, address: GuestAddress, data: &[u8]) {
        self.memory.write(address.as_u64(), data);
    }

    fn end_interrupt(&self, vector: u8) {
        if let Some(controller) = self.level_interrupts.get() {
            controller.end_interrupt(vector);
        }
    }

    // The report has the same effect as that of a driver for the panic device.
    fn report_crash(&self) {
        let port = PanicDevice::PORTS.start;
        self.ports.write(port, &[PanicDevice::PANICKED]);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use kiln_devices::PanicListener;

    use super::*;

    /// Ignores all reports.
    #[derive(Debug)]
    struct NoListener;

    impl PanicListener for NoListener {
        fn guest_panicked(&self) {}
    }

    #[test]
    fn a_crash_is_a_panic() {
        let device = Arc::new(PanicDevice::new(Box::new(NoListener), false));
        let devices = Devices::default();
        devices
            .ports
            .insert(PanicDevice::PORTS, device.clone())
            .unwrap();
        devices.report_crash();
        assert!(device.has_panicked());
    }
}
