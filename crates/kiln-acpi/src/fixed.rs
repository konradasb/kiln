//! The table of fixed hardware (FADT).
//!
//! The table declares that the VM has no fixed ACPI hardware except the registers of a PC for reset
//! and power-off. It also contains the address of the namespace.

use kiln_units::GuestAddress;

use crate::table::{self, HEADER_SIZE};
use crate::{AcpiError, Architecture, PcHardware};

/// The size of the table in ACPI 6.5.
const SIZE: usize = 276;

/// The major version of ACPI 6.5.
const REVISION: u8 = 6;

/// The minor version of ACPI 6.5.
const MINOR_REVISION: u8 = 5;

/// Offsets of the fields from the start of the table.
mod offset {
    /// The PC features (boot architecture flags).
    pub(super) const PC_FEATURES: usize = 109;
    /// The feature flags.
    pub(super) const FEATURES: usize = 112;
    /// The reset register.
    pub(super) const RESET_REGISTER: usize = 116;
    /// The value that triggers a reset.
    pub(super) const RESET_VALUE: usize = 128;
    /// The Arm features (Arm boot architecture flags).
    pub(super) const ARM_FEATURES: usize = 129;
    /// The minor version.
    pub(super) const MINOR_REVISION: usize = 131;
    /// The address of the namespace.
    pub(super) const NAMESPACE: usize = 140;
    /// The sleep control register.
    pub(super) const SLEEP_CONTROL: usize = 244;
    /// The sleep status register.
    pub(super) const SLEEP_STATUS: usize = 256;
    /// The hypervisor vendor.
    pub(super) const HYPERVISOR: usize = 268;
}

/// Boot architecture flags. The flag for a keyboard controller is absent, which declares that there
/// is no keyboard.
mod pc_feature {
    /// Legacy devices exist at I/O ports.
    pub(super) const PORT_DEVICES: u16 = 1 << 0;
    /// VGA does not exist, and the guest must not probe for it.
    pub(super) const NO_VGA: u16 = 1 << 2;
    /// PCI Express links do not support power management.
    pub(super) const NO_LINK_POWER_MANAGEMENT: u16 = 1 << 4;
}

/// Arm boot architecture flags.
mod arm_feature {
    /// The firmware interface PSCI starts vCPUs, and resets the VM and powers it off.
    pub(super) const PSCI: u16 = 1 << 0;
    /// PSCI is called with the instruction `HVC`.
    pub(super) const HYPERVISOR_CALL: u16 = 1 << 1;
}

/// Feature flags.
mod feature {
    /// The instruction `WBINVD` works.
    pub(super) const CACHE_FLUSH: u32 = 1 << 0;
    /// The power button is not fixed hardware.
    pub(super) const NO_FIXED_POWER_BUTTON: u32 = 1 << 4;
    /// The sleep button is not fixed hardware.
    pub(super) const NO_FIXED_SLEEP_BUTTON: u32 = 1 << 5;
    /// The reset register is supported.
    pub(super) const RESET_REGISTER: u32 = 1 << 10;
    /// The platform is hardware-reduced: fixed hardware does not exist.
    pub(super) const NO_FIXED_HARDWARE: u32 = 1 << 20;
}

/// Returns the table.
pub(crate) fn table(
    namespace: GuestAddress,
    architecture: &Architecture,
) -> Result<Vec<u8>, AcpiError> {
    let mut table = FixedHardware([0; SIZE - HEADER_SIZE]);
    table.put(offset::MINOR_REVISION, &[MINOR_REVISION]);
    table.put(offset::NAMESPACE, &namespace.as_u64().to_le_bytes());
    table.put(offset::HYPERVISOR, b"KILN");
    let features = feature::CACHE_FLUSH
        | feature::NO_FIXED_POWER_BUTTON
        | feature::NO_FIXED_SLEEP_BUTTON
        | feature::NO_FIXED_HARDWARE;
    let features = match architecture {
        Architecture::X86_64(hardware) => {
            table.put_pc_hardware(hardware)?;
            features | feature::RESET_REGISTER
        }
        Architecture::Aarch64(_) => {
            let arm_features = arm_feature::PSCI | arm_feature::HYPERVISOR_CALL;
            table.put(offset::ARM_FEATURES, &arm_features.to_le_bytes());
            features
        }
    };
    table.put(offset::FEATURES, &features.to_le_bytes());
    table::table(*b"FACP", REVISION, &table.0)
}

/// The fields of the table after the header.
struct FixedHardware([u8; SIZE - HEADER_SIZE]);

impl FixedHardware {
    /// Sets the field at an offset from the start of the table.
    fn put(&mut self, offset: usize, bytes: &[u8]) {
        let start = offset - HEADER_SIZE;
        self.0[start..start + bytes.len()].copy_from_slice(bytes);
    }

    /// Sets the fields that only a PC has.
    fn put_pc_hardware(&mut self, hardware: &PcHardware) -> Result<(), AcpiError> {
        let PcHardware { reset, power, .. } = hardware;
        let features =
            pc_feature::PORT_DEVICES | pc_feature::NO_VGA | pc_feature::NO_LINK_POWER_MANAGEMENT;
        self.put(offset::PC_FEATURES, &features.to_le_bytes());
        self.put(offset::RESET_VALUE, &[reset.value]);
        for (offset, device, port) in [
            (offset::RESET_REGISTER, "the reset port", reset.port),
            (offset::SLEEP_CONTROL, "the power control", power.control),
            (offset::SLEEP_STATUS, "the power control", power.status),
        ] {
            self.put(offset, &port_register(device, port)?);
        }
        Ok(())
    }
}

/// Returns the address of an 8-bit register at an I/O port, in the generic address structure of
/// ACPI.
fn port_register(device: &'static str, port: u64) -> Result<[u8; 12], AcpiError> {
    /// The address space of I/O ports.
    const PORT: u8 = 1;
    /// The width of the register in bits.
    const BITS: u8 = 8;
    /// Accesses have a size of one byte.
    const BYTE_ACCESS: u8 = 1;
    let out_of_reach = |_| AcpiError::AddressOutOfReach {
        device,
        address: port,
    };
    let [low, high] = u16::try_from(port).map_err(out_of_reach)?.to_le_bytes();
    Ok([PORT, BITS, 0, BYTE_ACCESS, low, high, 0, 0, 0, 0, 0, 0])
}
