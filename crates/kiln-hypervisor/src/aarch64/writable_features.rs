//! The parts of the feature registers that a VM can limit.

use crate::{FeatureRegister, RegisterId};

/// The number of feature registers, which is that of KVM (`KVM_ARM_FEATURE_ID_RANGE_SIZE`).
const REGISTERS: usize = 192;

/// The writable bits of the feature registers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WritableFeatures([u64; REGISTERS]);

impl WritableFeatures {
    /// Returns the masks of a hypervisor that does not let the VMM limit any feature.
    #[must_use]
    pub const fn none() -> Self {
        Self([0; REGISTERS])
    }

    /// Returns the masks with these writable bits, in the order of KVM: 8 times `CRm`
    /// plus `op2`.
    #[must_use]
    pub const fn new(bits: [u64; REGISTERS]) -> Self {
        Self(bits)
    }

    /// Returns the writable bits of a register.
    #[must_use]
    pub fn bits(&self, register: FeatureRegister) -> u64 {
        self.0.get(register.index()).copied().unwrap_or(0)
    }
}

/// The processor features of a new vCPU.
#[derive(Clone, Debug)]
pub struct VcpuFeatures {
    /// The requested registers with their values.
    pub registers: Vec<(RegisterId, u64)>,
    /// The bits of the registers that the VMM can change.
    pub writable: WritableFeatures,
}
