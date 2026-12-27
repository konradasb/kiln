//! Arm `PrimeCell` devices: the platform devices of an aarch64 machine.
//!
//! These devices have 32-bit registers at multiples of 4 bytes. Guests also access the registers
//! with narrower instructions. The last eight registers of a device identify its model, and Linux
//! selects the driver by them.

mod clock;
mod power_button;

pub use clock::PrimeCellClock;
pub use power_button::{PowerButton, PowerButtonState};

/// The size of the address range of a device.
const SIZE: u64 = 0x1000;

/// The offset of the first identification register.
const IDENTIFICATION: u64 = 0xfe0;

/// The last four identification registers, which are the same for all `PrimeCell` devices.
const CELL_ID: [u8; 4] = [0x0d, 0xf0, 0x05, 0xb1];

/// A device with registers of 32 bits.
trait WordRegisters {
    /// The first four identification registers.
    const PERIPHERAL_ID: [u8; 4];

    /// Reads the register at an offset.
    fn read_register(&self, offset: u64) -> u32;

    /// Writes the register at an offset.
    fn write_register(&self, offset: u64, value: u32);
}

/// Reads a register. If the access is wider than the register, the additional bytes are zero.
fn read<D: WordRegisters>(device: &D, offset: u64, data: &mut [u8]) {
    let mut identification = (IDENTIFICATION..SIZE)
        .step_by(4)
        .zip(D::PERIPHERAL_ID.iter().chain(&CELL_ID));
    let value = match identification.find(|(register, _)| *register == offset) {
        Some((_, id)) => u32::from(*id),
        None => device.read_register(offset),
    };
    data.fill(0);
    for (target, byte) in data.iter_mut().zip(value.to_le_bytes()) {
        *target = byte;
    }
}

/// Writes a register. If the access is narrower than the register, the other bytes become zero.
fn write<D: WordRegisters>(device: &D, offset: u64, data: &[u8]) {
    let mut value = [0; 4];
    for (target, byte) in value.iter_mut().zip(data) {
        *target = *byte;
    }
    device.write_register(offset, u32::from_le_bytes(value));
}
