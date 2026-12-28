//! The address ranges for BARs, and the BARs in them, as bus devices.

use std::sync::Arc;

use kiln_bus::{BusDevice, BusRange};

use super::{Function, PciBus};

/// An address range for BARs, as a device on the memory bus.
#[derive(Debug)]
pub struct BarWindow {
    /// The bus.
    bus: Arc<PciBus>,
    /// The first address.
    start: u64,
}

impl BarWindow {
    /// Returns the window at [`PciBus::BAR_ADDRESSES`].
    #[must_use]
    pub fn below_4_gib(bus: Arc<PciBus>) -> Self {
        let start = PciBus::BAR_ADDRESSES.start;
        Self { bus, start }
    }

    /// Returns the window for large BARs, above the RAM. A bus has at most one, which remains at
    /// the addresses of the first call. The guest must not run yet.
    #[must_use]
    pub fn above_ram(bus: Arc<PciBus>, addresses: BusRange) -> Self {
        let start = bus.high_addresses.get_or_init(|| addresses).start;
        Self { bus, start }
    }
}

impl BusDevice for BarWindow {
    fn read(&self, offset: u64, data: &mut [u8]) {
        self.bus.bars.read(self.start.saturating_add(offset), data);
    }

    fn write(&self, offset: u64, data: &[u8]) {
        self.bus.bars.write(self.start.saturating_add(offset), data);
    }
}

/// The BAR of a function, as a device on [`PciBus::bars`].
#[derive(Debug)]
pub(super) struct Bar {
    /// The function.
    pub(super) function: Arc<dyn Function>,
    /// The index of the BAR.
    pub(super) index: usize,
}

impl BusDevice for Bar {
    fn read(&self, offset: u64, data: &mut [u8]) {
        self.function.read_bar(self.index, offset, data);
    }

    fn write(&self, offset: u64, data: &[u8]) {
        self.function.write_bar(self.index, offset, data);
    }
}
