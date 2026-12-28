//! Access to the configuration spaces.
//!
//! The ACPI tables describe a memory range (ECAM). PCs also have a pair of I/O ports for this
//! purpose, which PC firmware requires. Only guests with firmware have them, because Linux would
//! prefer the ports, and each access through them causes two VM exits.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use kiln_bus::{BusDevice, BusRange};
use kiln_units::GuestAddress;

use crate::bus::ConfigurationAddress;
use crate::{PciBus, Slot};

/// The number of address bits within the functions of one slot.
const SLOT_SHIFT: u32 = 15;

/// The ECAM range, as a device on the memory bus.
#[derive(Debug)]
pub struct ConfigurationMemory(pub Arc<PciBus>);

impl ConfigurationMemory {
    /// The address range: 4 KiB for each function of the only bus.
    pub const ADDRESSES: BusRange = BusRange {
        start: 0xe000_0000,
        size: 1 << 20,
    };

    /// Returns the address of the configuration space of the function in a slot.
    pub(crate) fn address_of(slot: Slot) -> GuestAddress {
        let offset = u64::from(slot.number()) << SLOT_SHIFT;
        GuestAddress::new(Self::ADDRESSES.start.saturating_add(offset))
    }

    /// Returns the target of an access.
    fn target(offset: u64) -> Option<ConfigurationAddress> {
        let slot = offset >> SLOT_SHIFT & 0x1f;
        let function = offset >> 12 & 0b111;
        ConfigurationAddress::new(offset >> 20, slot, function, offset & 0xfff)
    }
}

impl BusDevice for ConfigurationMemory {
    fn read(&self, offset: u64, data: &mut [u8]) {
        if let Some(target) = Self::target(offset) {
            self.0.read_configuration(target, data);
        }
    }

    fn write(&self, offset: u64, data: &[u8]) {
        if let Some(target) = Self::target(offset) {
            self.0.write_configuration(target, data);
        }
    }
}

/// The offset of the data ports in [`ConfigurationPorts::PORTS`]. The address port precedes them.
const DATA_PORTS: u64 = 4;

/// The configuration ports of a PC, as a device on the port bus. The guest writes the address of a
/// register to one port, and then accesses this register at the other.
#[derive(Debug)]
pub struct ConfigurationPorts {
    /// The bus.
    bus: Arc<PciBus>,
    /// The content of the address port. If several vCPUs use the ports at the same time without a
    /// lock, they access wrong registers, as on real hardware.
    address: AtomicU32,
}

impl ConfigurationPorts {
    /// The address port and the data ports, each with 32 bits.
    pub const PORTS: BusRange = BusRange {
        start: 0xcf8,
        size: 8,
    };

    /// Returns ports with this saved address. The address after a reset is 0.
    #[must_use]
    pub fn new(bus: Arc<PciBus>, address: u32) -> Self {
        Self {
            bus,
            address: AtomicU32::new(address),
        }
    }

    /// Returns the content of the address port, for a snapshot.
    #[must_use]
    pub fn address(&self) -> u32 {
        self.address.load(Ordering::Relaxed)
    }

    /// Sets the state after a reset.
    pub fn reset(&self) {
        self.address.store(0, Ordering::Relaxed);
    }

    /// Returns the target of an access to the data port with this offset. The address must have the
    /// bit that enables configuration accesses.
    fn target(&self, port: u64) -> Option<ConfigurationAddress> {
        const ENABLE: u32 = 1 << 31;
        let address = self.address();
        if address & ENABLE == 0 {
            return None;
        }
        let address = u64::from(address);
        let register = (address & 0xfc) | (port & 0b11);
        ConfigurationAddress::new(
            address >> 16 & 0xff,
            address >> 11 & 0x1f,
            address >> 8 & 0b111,
            register,
        )
    }
}

impl BusDevice for ConfigurationPorts {
    fn read(&self, offset: u64, data: &mut [u8]) {
        if offset < DATA_PORTS {
            if data.len() == size_of::<u32>() {
                data.copy_from_slice(&self.address().to_le_bytes());
            }
        } else if let Some(target) = self.target(offset) {
            self.bus.read_configuration(target, data);
        }
    }

    /// Accepts only 32-bit writes to the address port. Other widths address different registers of
    /// some chipsets, for example one for resets.
    fn write(&self, offset: u64, data: &[u8]) {
        if offset < DATA_PORTS {
            if let Ok(address) = data.try_into() {
                let address = u32::from_le_bytes(address);
                self.address.store(address, Ordering::Relaxed);
            }
        } else if let Some(target) = self.target(offset) {
            self.bus.write_configuration(target, data);
        }
    }
}

#[cfg(kani)]
mod proofs;
