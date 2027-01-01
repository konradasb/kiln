//! The registers of a vCPU, and their values after a reset.
//!
//! `kiln-hypervisor` identifies a register by the ID of KVM. For most system registers, this ID and
//! the number in the framework contain the same encoding of the architecture.

use std::ops::RangeInclusive;

use kiln_hypervisor::{RegisterId, vcpu_affinity};

/// The program counter (`HV_REG_PC`).
pub(crate) const PROGRAM_COUNTER: Register = Register::Core(31);
/// The control register of the floating-point unit (`HV_REG_FPCR`).
pub(crate) const FLOATING_POINT_CONTROL: Register = Register::Core(32);
/// The status register of the floating-point unit (`HV_REG_FPSR`).
pub(crate) const FLOATING_POINT_STATUS: Register = Register::Core(33);
/// The processor state (`HV_REG_CPSR`).
pub(crate) const PROCESSOR_STATE: Register = Register::Core(34);
/// `MIDR_EL1`.
const MAIN_ID: Register = Register::System(0xc000);
/// `MPIDR_EL1`.
pub(crate) const AFFINITY: Register = Register::System(0xc005);
/// `SCTLR_EL1`.
pub(crate) const SYSTEM_CONTROL: Register = Register::System(0xc080);
/// `SPSR_EL1`.
pub(crate) const SAVED_PROCESSOR_STATE: Register = Register::System(0xc200);
/// `ELR_EL1`.
pub(crate) const EXCEPTION_LINK: Register = Register::System(0xc201);
/// `SP_EL0`.
const USER_STACK_POINTER: Register = Register::System(0xc208);
/// `ESR_EL1`.
pub(crate) const EXCEPTION_SYNDROME: Register = Register::System(0xc290);
/// `FAR_EL1`.
pub(crate) const FAULT_ADDRESS: Register = Register::System(0xc300);
/// `VBAR_EL1`.
pub(crate) const EXCEPTION_VECTORS: Register = Register::System(0xc600);
/// `CNTV_CTL_EL0`.
const TIMER_CONTROL: u16 = 0xdf19;
/// `CNTV_CVAL_EL0`.
const TIMER_DEADLINE: u16 = 0xdf1a;
/// `SP_EL1`.
const KERNEL_STACK_POINTER: Register = Register::System(0xe208);

/// The system registers that the guest can change, except those of [`BREAKPOINTS`]. All of them are
/// 0 after a reset, except [`SYSTEM_CONTROL`].
const WRITABLE: &[u16] = &[
    0x8010, // MDCCINT_EL1
    0x8012, // MDSCR_EL1
    0xc080, // SCTLR_EL1
    0xc081, // ACTLR_EL1
    0xc082, // CPACR_EL1
    0xc100, // TTBR0_EL1
    0xc101, // TTBR1_EL1
    0xc102, // TCR_EL1
    0xc108, // APIAKeyLo_EL1
    0xc109, // APIAKeyHi_EL1
    0xc10a, // APIBKeyLo_EL1
    0xc10b, // APIBKeyHi_EL1
    0xc110, // APDAKeyLo_EL1
    0xc111, // APDAKeyHi_EL1
    0xc112, // APDBKeyLo_EL1
    0xc113, // APDBKeyHi_EL1
    0xc118, // APGAKeyLo_EL1
    0xc119, // APGAKeyHi_EL1
    0xc200, // SPSR_EL1
    0xc201, // ELR_EL1
    0xc208, // SP_EL0
    0xc288, // AFSR0_EL1
    0xc289, // AFSR1_EL1
    0xc290, // ESR_EL1
    0xc300, // FAR_EL1
    0xc3a0, // PAR_EL1
    0xc510, // MAIR_EL1
    0xc518, // AMAIR_EL1
    0xc600, // VBAR_EL1
    0xc681, // CONTEXTIDR_EL1
    0xc684, // TPIDR_EL1
    0xc687, // SCXTNUM_EL1
    0xc708, // CNTKCTL_EL1
    0xd000, // CSSELR_EL1
    0xde82, // TPIDR_EL0
    0xde83, // TPIDRRO_EL0
    0xde85, // TPIDR2_EL0
    0xde87, // SCXTNUM_EL0
    0xdf11, // CNTP_CTL_EL0
    0xdf12, // CNTP_CVAL_EL0
    TIMER_CONTROL,
    TIMER_DEADLINE,
    0xe208, // SP_EL1
];

/// The registers in [`WRITABLE`] that depend on a feature of the processor.
const OPTIONAL: [u16; 3] = [0xc687, 0xde85, 0xde87];

/// The numbers of the first breakpoint and the first watchpoint: `DBGBVR0_EL1`, `DBGBCR0_EL1`,
/// `DBGWVR0_EL1` and `DBGWCR0_EL1`. The registers of the next ones follow at a distance of 8.
const BREAKPOINTS: RangeInclusive<u16> = 0x8004..=0x8007;

/// The maximum number of breakpoints and of watchpoints in the architecture. The framework has
/// registers for all of them, and all are 0 after a reset.
const BREAKPOINT_COUNT: u16 = 16;

/// The registers of the interrupt controller that belong to a vCPU, and that the guest can change.
/// The framework excludes them from the state of the interrupt controller.
const INTERRUPT_INTERFACE: [u16; 8] = [
    0xc664, // ICC_CTLR_EL1
    0xc230, // ICC_PMR_EL1
    0xc643, // ICC_BPR0_EL1
    0xc663, // ICC_BPR1_EL1
    0xc644, // ICC_AP0R0_EL1
    0xc648, // ICC_AP1R0_EL1
    0xc666, // ICC_IGRPEN0_EL1
    0xc667, // ICC_IGRPEN1_EL1
];

/// The feature registers of the framework: the number of the system register, and that of the
/// constant in `hv_feature_reg_t`.
const FEATURES: &[(u16, u32)] = &[
    (0xc020, 7),  // ID_AA64PFR0_EL1
    (0xc021, 8),  // ID_AA64PFR1_EL1
    (0xc028, 0),  // ID_AA64DFR0_EL1
    (0xc029, 1),  // ID_AA64DFR1_EL1
    (0xc030, 2),  // ID_AA64ISAR0_EL1
    (0xc031, 3),  // ID_AA64ISAR1_EL1
    (0xc038, 4),  // ID_AA64MMFR0_EL1
    (0xc039, 5),  // ID_AA64MMFR1_EL1
    (0xc03a, 6),  // ID_AA64MMFR2_EL1
    (0xc801, 10), // CLIDR_EL1
    (0xd801, 9),  // CTR_EL0
    (0xd807, 11), // DCZID_EL0
];

/// `ID_AA64PFR1_EL1`, which declares SME and MTE.
const PROCESSOR_FEATURES_1: u16 = 0xc021;

/// The field of [`PROCESSOR_FEATURES_1`] for SME.
const MATRIX_EXTENSION: u64 = 0xf << 24;

/// The fields of [`PROCESSOR_FEATURES_1`] for MTE: `MTE`, `MTE_frac` and `MTEX`.
const MEMORY_TAGGING: u64 = 0xf << 8 | 0xf << 40 | 0xf << 52;

/// The feature registers that are 0 for the guest: `ID_AA64PFR2_EL1` with the parts of MTE, and
/// `ID_AA64ZFR0_EL1` and `ID_AA64SMFR0_EL1`, which describe only SVE and SME.
const HIDDEN_FEATURES: [u16; 3] = [0xc022, 0xc024, 0xc025];

/// The model of the processor: Apple as the manufacturer, and no particular model. This is the
/// default of the framework.
const GENERIC_MODEL: u64 = 0x610f_0000;

/// The bits of `MPIDR_EL1` that are always set.
const AFFINITY_RESERVED: u64 = 1 << 31;

/// The state of a vCPU after a reset: the exception level 1 with its own stack, and all interrupts
/// masked.
const RESET_PROCESSOR_STATE: u64 = 0x3c5;

/// `SCTLR_EL1` after a reset: the MMU and the caches are off. KVM uses the same value.
const RESET_SYSTEM_CONTROL: u64 = 0x00c5_0078;

/// A register of the framework.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Register {
    /// A core register, by its number in `hv_reg_t`. X0 to X30 have the numbers 0 to 30.
    Core(u32),
    /// A system register, by its number in `hv_sys_reg_t`.
    System(u16),
    /// A system register of the interrupt controller, by its number in `hv_gic_icc_reg_t`. It
    /// exists only in a VM with an interrupt controller.
    Interrupt(u16),
}

/// The origin of the value that a register has in a new vCPU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InitialValue {
    /// This value, which the vCPU also has after each reset.
    Reset(u64),
    /// A constant value, which the framework reports for a number in `hv_feature_reg_t`. The bits
    /// of `hidden` are cleared.
    Feature {
        /// The number of the feature register.
        number: u32,
        /// The bits that the guest does not see.
        hidden: u64,
    },
    /// This constant value.
    Constant(u64),
}

/// The part of an ID that denotes a 64-bit system register, without its encoding.
const SYSTEM: u64 = 0x6030_0000_0013_0000;

/// The registers whose IDs do not contain the number in the framework. The ID of the comparison
/// value of the virtual timer has the encoding of another register.
const NAMED: [(RegisterId, Register); 7] = [
    (RegisterId::PROGRAM_COUNTER, PROGRAM_COUNTER),
    (RegisterId::PROCESSOR_STATE, PROCESSOR_STATE),
    (RegisterId::USER_STACK_POINTER, USER_STACK_POINTER),
    (RegisterId::KERNEL_STACK_POINTER, KERNEL_STACK_POINTER),
    (RegisterId::EXCEPTION_LINK, EXCEPTION_LINK),
    (RegisterId::SAVED_PROCESSOR_STATE, SAVED_PROCESSOR_STATE),
    (
        RegisterId::new(SYSTEM | 0xdf02),
        Register::System(TIMER_DEADLINE),
    ),
];

impl Register {
    /// Returns the ID of KVM, or `None` for the registers `FPCR` and `FPSR`, which have 32 bits.
    pub(crate) fn id(self) -> Option<RegisterId> {
        if let Some((id, _)) = NAMED.iter().find(|(_, register)| *register == self) {
            return Some(*id);
        }
        match self {
            Self::Core(index) => RegisterId::general(index.into()),
            Self::System(number) | Self::Interrupt(number) => {
                Some(RegisterId::new(SYSTEM | u64::from(number)))
            }
        }
    }

    /// Returns the register with an ID of KVM, or `None` if the framework does not have it.
    pub(crate) fn of(id: RegisterId) -> Option<Self> {
        if let Some((_, register)) = NAMED.iter().find(|(named, _)| *named == id) {
            return Some(*register);
        }
        // This ID belongs to the counter, which is not a register for the framework.
        if id == RegisterId::VIRTUAL_COUNTER {
            return None;
        }
        if let Some(index) = (0..=30).find(|index| RegisterId::general(*index) == Some(id)) {
            return u32::try_from(index).ok().map(Self::Core);
        }
        let number = u16::try_from(id.number() ^ SYSTEM).ok()?;
        let register = if INTERRUPT_INTERFACE.contains(&number) {
            Self::Interrupt(number)
        } else {
            Self::System(number)
        };
        register.initial_value(0).map(|_| register)
    }

    /// Returns the initial value for the vCPU with this index, or `None` if the framework does not
    /// have the register.
    pub(crate) fn initial_value(self, index: u32) -> Option<InitialValue> {
        let number = match self {
            PROCESSOR_STATE => return Some(InitialValue::Reset(RESET_PROCESSOR_STATE)),
            SYSTEM_CONTROL => return Some(InitialValue::Reset(RESET_SYSTEM_CONTROL)),
            MAIN_ID => return Some(InitialValue::Constant(GENERIC_MODEL)),
            AFFINITY => {
                let affinity = AFFINITY_RESERVED | u64::from(vcpu_affinity(index));
                return Some(InitialValue::Constant(affinity));
            }
            Self::Core(number) => return (number < 35).then_some(InitialValue::Reset(0)),
            Self::Interrupt(number) => {
                let is_known = INTERRUPT_INTERFACE.contains(&number);
                return is_known.then_some(InitialValue::Reset(0));
            }
            Self::System(number) => number,
        };
        if WRITABLE.contains(&number) || breakpoints().any(|register| register == number) {
            return Some(InitialValue::Reset(0));
        }
        let feature = FEATURES.iter().find(|(register, _)| *register == number);
        if let Some((_, feature)) = feature {
            let hidden = if number == PROCESSOR_FEATURES_1 {
                MATRIX_EXTENSION | MEMORY_TAGGING
            } else {
                0
            };
            return Some(InitialValue::Feature {
                number: *feature,
                hidden,
            });
        }
        // The architecture reserves these encodings for feature registers. The guest reads 0 from
        // those that are not defined.
        (0xc008..=0xc03f)
            .contains(&number)
            .then_some(InitialValue::Constant(0))
    }

    /// Returns the registers that a reset changes.
    pub(crate) fn all_writable() -> impl Iterator<Item = Self> {
        let system = WRITABLE.iter().copied().chain(breakpoints());
        (0..35)
            .map(Self::Core)
            .chain(system.map(Self::System))
            .chain(INTERRUPT_INTERFACE.map(Self::Interrupt))
    }

    /// Returns whether only some processors have the register.
    pub(crate) fn is_optional(self) -> bool {
        matches!(self, Self::System(number) if OPTIONAL.contains(&number))
    }

    /// Returns the registers whose values Kiln sets once, before the first run.
    ///
    /// They hide SME. The framework offers it from Apple M4, but its state would then be part of
    /// each vCPU, and some programs assume that a processor with SME also has SVE.
    ///
    /// They also hide MTE. Snapshots and forks contain no tags of the memory, and the framework has
    /// no access to the registers of MTE.
    pub(crate) fn all_constant() -> impl Iterator<Item = Self> {
        let hidden = [PROCESSOR_FEATURES_1].into_iter().chain(HIDDEN_FEATURES);
        [MAIN_ID, AFFINITY]
            .into_iter()
            .chain(hidden.map(Self::System))
    }
}

/// Returns the numbers of the registers of all breakpoints and watchpoints.
fn breakpoints() -> impl Iterator<Item = u16> {
    (0..BREAKPOINT_COUNT).flat_map(|index| {
        BREAKPOINTS.map(move |first| first.saturating_add(index.saturating_mul(8)))
    })
}

#[cfg(test)]
mod tests {
    use kiln_hypervisor::{FeatureRegister, GicAddresses};
    use kiln_units::GuestAddress;

    use super::*;
    use crate::framework::{ThreadVcpu, VirtualMachine};
    use crate::interrupt_controller::message_interrupts;
    use crate::only_vm;

    #[test]
    fn registers_have_the_numbers_of_the_framework() {
        let registers = [
            (RegisterId::X0, Register::Core(0)),
            (RegisterId::general(30).unwrap(), Register::Core(30)),
            (RegisterId::PROGRAM_COUNTER, Register::Core(31)),
            (RegisterId::PROCESSOR_STATE, Register::Core(34)),
            (RegisterId::KERNEL_STACK_POINTER, Register::System(0xe208)),
            (RegisterId::KERNEL_PAGE_TABLE, Register::System(0xc101)),
            (
                RegisterId::new(0x6030_0000_0013_df19),
                Register::System(TIMER_CONTROL),
            ),
            (
                RegisterId::new(0x6030_0000_0013_df02),
                Register::System(TIMER_DEADLINE),
            ),
            (FeatureRegister::new(4, 0).into(), Register::System(0xc020)),
            (
                RegisterId::new(0x6030_0000_0013_807f),
                Register::System(0x807f),
            ),
            (
                RegisterId::new(0x6030_0000_0013_c667),
                Register::Interrupt(0xc667),
            ),
        ];
        for (id, register) in registers {
            assert_eq!(Register::of(id), Some(register), "{id}");
        }
    }

    #[test]
    fn unknown_registers_are_refused() {
        let unknown = [
            RegisterId::VIRTUAL_COUNTER,
            RegisterId::PHYSICAL_COUNTER,
            RegisterId::VECTOR_LENGTHS,
            RegisterId::FLOATING_POINT_STATUS,
            RegisterId::vector(0),
            RegisterId::new(0),
            RegisterId::new(u64::MAX),
        ];
        for id in unknown {
            assert_eq!(Register::of(id), None, "{id}");
        }
    }

    #[test]
    fn every_register_has_an_initial_value() {
        for register in Register::all_writable() {
            let value = register.initial_value(0);
            assert!(
                matches!(value, Some(InitialValue::Reset(_))),
                "{register:?}"
            );
        }
        for register in Register::all_constant() {
            assert!(register.initial_value(0).is_some(), "{register:?}");
        }
    }

    #[test]
    fn the_guest_sees_neither_matrices_nor_memory_tags() {
        let initial = Register::System(PROCESSOR_FEATURES_1).initial_value(0);
        let Some(InitialValue::Feature { hidden, .. }) = initial else {
            panic!("{initial:?}");
        };
        // A processor with MTE3, SME2, and the features BTI and SSBS2.
        let processor = 0x0010_0100_0200_0321;
        assert_eq!(processor & !hidden, 0x21);
    }

    #[test]
    fn the_affinity_depends_on_the_index() {
        let affinity = |index| AFFINITY.initial_value(index);
        assert_eq!(affinity(0), Some(InitialValue::Constant(0x8000_0000)));
        assert_eq!(affinity(17), Some(InitialValue::Constant(0x8000_0101)));
    }

    /// Returns the reason why a register is not part of the state of a vCPU, or `None` if no reason
    /// is known.
    fn reason_for_omission(number: u16) -> Option<&'static str> {
        let group = number >> 7 & 0xf;
        match number {
            // `CNTP_TVAL_EL0`
            0xdf10 => Some("another view of the comparison value"),
            // `SMPRI_EL1` and `SMCR_EL1`
            0xc094 | 0xc096 => Some("belongs to SME, which the guest does not have"),
            _ if group == 15 => {
                Some("belongs to the processor, and raises an exception in a guest")
            }
            _ => None,
        }
    }

    #[test]
    #[ignore = "needs Hypervisor.framework"]
    fn the_state_contains_every_register_of_the_framework() {
        let _only = only_vm();
        let vm = VirtualMachine::create(36).unwrap();
        let addresses = GicAddresses {
            distributor: GuestAddress::new(0x0800_0000),
            redistributors: GuestAddress::new(0x1000_0000),
            message_controller: GuestAddress::new(0x0808_0000),
        };
        vm.create_interrupt_controller(&addresses, message_interrupts())
            .unwrap();
        let vcpu = ThreadVcpu::create().unwrap();
        let readable = (0x8000..=u16::MAX).filter(|number| vcpu.system_register(*number).is_ok());
        let readable: Vec<_> = readable.collect();
        assert!(readable.len() > 100, "{readable:x?}");
        let missing: Vec<_> = readable
            .into_iter()
            .filter(|number| Register::System(*number).initial_value(0).is_none())
            .filter(|number| reason_for_omission(*number).is_none())
            .collect();
        assert!(missing.is_empty(), "{missing:x?}");

        let interface = (0..=u16::MAX).filter(|number| vcpu.interrupt_register(*number).is_ok());
        // `ICC_RPR_EL1` depends on the others, and `ICC_SRE_EL1` is constant.
        let interface = interface.filter(|number| ![0xc65b, 0xc665].contains(number));
        let mut known = INTERRUPT_INTERFACE;
        known.sort_unstable();
        assert!(interface.eq(known));
        drop(vcpu);
        vm.destroy().unwrap();
    }
}
