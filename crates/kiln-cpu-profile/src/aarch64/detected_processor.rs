//! The aarch64 processor as a guest detects it at its boot.

use super::address_size::arm_address_bits;
use super::{ArmFeatureSet, ArmIdRegister, MainId};

/// The properties of an aarch64 processor that a guest detects only at its boot. A host that
/// continues the guest must match them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DetectedArmProcessor {
    /// The processor model, or `None` if it is unknown.
    pub main_id: Option<MainId>,
    /// The size of physical addresses in bits.
    pub address_bits: u32,
    /// The features with a name.
    pub features: ArmFeatureSet,
}

impl DetectedArmProcessor {
    /// Reads the properties from the value of `MIDR_EL1` and those of the feature registers. A
    /// missing register counts as zero.
    #[must_use]
    pub fn read(main_id: Option<u64>, value: impl Fn(ArmIdRegister) -> Option<u64>) -> Self {
        let value = |register| value(register).unwrap_or(0);
        Self {
            main_id: main_id.map(MainId::of_register),
            address_bits: arm_address_bits(value(ArmIdRegister::Memory0)),
            features: ArmFeatureSet::read(value),
        }
    }
}
