//! The registers that describe the features of a processor.

use std::fmt::{self, Display, Formatter};

/// A register with fields for features.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ArmIdRegister {
    /// `ID_AA64PFR0_EL1`: exception levels and security features.
    Processor0,
    /// `ID_AA64PFR1_EL1`: more security features.
    Processor1,
    /// `ID_AA64PFR2_EL1`: features of floating-point modes.
    Processor2,
    /// `ID_AA64ISAR0_EL1`: instructions.
    Instructions0,
    /// `ID_AA64ISAR1_EL1`: instructions.
    Instructions1,
    /// `ID_AA64ISAR2_EL1`: instructions.
    Instructions2,
    /// `ID_AA64ISAR3_EL1`: instructions.
    Instructions3,
    /// `ID_AA64MMFR0_EL1`: the memory model.
    Memory0,
    /// `ID_AA64MMFR1_EL1`: the memory model.
    Memory1,
    /// `ID_AA64MMFR2_EL1`: the memory model.
    Memory2,
    /// `ID_AA64MMFR3_EL1`: the memory model.
    Memory3,
}

impl ArmIdRegister {
    /// All registers.
    pub const ALL: [Self; 11] = [
        Self::Processor0,
        Self::Processor1,
        Self::Processor2,
        Self::Instructions0,
        Self::Instructions1,
        Self::Instructions2,
        Self::Instructions3,
        Self::Memory0,
        Self::Memory1,
        Self::Memory2,
        Self::Memory3,
    ];

    /// Returns the variable part of the register's encoding: `CRm` and `op2`. In all of these
    /// registers, `op0` is 3, and `op1` and `CRn` are 0.
    #[must_use]
    pub const fn encoding(self) -> (u8, u8) {
        match self {
            Self::Processor0 => (4, 0),
            Self::Processor1 => (4, 1),
            Self::Processor2 => (4, 2),
            Self::Instructions0 => (6, 0),
            Self::Instructions1 => (6, 1),
            Self::Instructions2 => (6, 2),
            Self::Instructions3 => (6, 3),
            Self::Memory0 => (7, 0),
            Self::Memory1 => (7, 1),
            Self::Memory2 => (7, 2),
            Self::Memory3 => (7, 3),
        }
    }

    /// Returns the positions of the fields that do not describe a feature that a profile can hide:
    ///
    /// - fields that KVM cannot change on any version of Linux;
    /// - fields that depend on the VM, such as the interface of the interrupt controller;
    /// - fields in which zero does not mean that the feature is absent.
    pub(super) const fn fixed_fields(self) -> &'static [u32] {
        match self {
            // EL0 to EL3, FP, AdvSIMD, GIC, RAS, SEL2, MPAM, AMU, RME.
            Self::Processor0 => &[0, 4, 8, 12, 16, 20, 24, 28, 36, 40, 44, 52],
            // MTE, RAS_frac, MPAM_frac, SME, RNDR_trap, NMI, MTE_frac, GCS, THE, MTEX, PFAR.
            Self::Processor1 => &[8, 12, 16, 24, 28, 36, 40, 44, 48, 52, 60],
            // The parts of MTE, and GCIE.
            Self::Processor2 => &[0, 4, 8, 12],
            Self::Instructions0 | Self::Instructions3 => &[],
            // APA, API, GPA, GPI.
            Self::Instructions1 => &[4, 8, 24, 28],
            // GPA3, APA3, PAC_frac.
            Self::Instructions2 => &[8, 12, 24],
            // PARANGE, ASIDBITS, SNSMEM, the granules, FGT.
            Self::Memory0 => &[0, 4, 12, 20, 24, 28, 32, 36, 40, 56],
            // VMIDBits, VH, SpecSEI, XNX, TWED, HCX.
            Self::Memory1 => &[4, 8, 24, 28, 32, 40],
            // CCIDX, NV, IDS, FWB, EVT.
            Self::Memory2 => &[20, 24, 36, 40, 56],
            // S2PIE, S2POE, and the description of memory errors.
            Self::Memory3 => &[12, 20, 40, 44, 52, 56, 60],
        }
    }
}

/// The name in the Arm Architecture Reference Manual.
impl Display for ArmIdRegister {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Processor0 => "ID_AA64PFR0_EL1",
            Self::Processor1 => "ID_AA64PFR1_EL1",
            Self::Processor2 => "ID_AA64PFR2_EL1",
            Self::Instructions0 => "ID_AA64ISAR0_EL1",
            Self::Instructions1 => "ID_AA64ISAR1_EL1",
            Self::Instructions2 => "ID_AA64ISAR2_EL1",
            Self::Instructions3 => "ID_AA64ISAR3_EL1",
            Self::Memory0 => "ID_AA64MMFR0_EL1",
            Self::Memory1 => "ID_AA64MMFR1_EL1",
            Self::Memory2 => "ID_AA64MMFR2_EL1",
            Self::Memory3 => "ID_AA64MMFR3_EL1",
        })
    }
}
