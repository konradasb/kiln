//! The ID of a register of a vCPU.

use std::fmt::{self, Debug, Display, Formatter};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// The part of an ID that is common to all 64-bit registers of aarch64.
const SIZE_64: u64 = 0x6030_0000_0000_0000;

/// The part of an ID that is common to all 32-bit registers of aarch64.
const SIZE_32: u64 = 0x6020_0000_0000_0000;

/// The part of an ID that is common to all 128-bit registers of aarch64.
const SIZE_128: u64 = 0x6040_0000_0000_0000;

/// The part of an ID that is common to all 2048-bit registers of aarch64.
const SIZE_2048: u64 = 0x6080_0000_0000_0000;

/// The part of an ID that denotes a register of SVE.
const SCALABLE_VECTOR: u64 = 0x0015_0000;

/// The part of an ID that denotes a core register.
const CORE: u64 = 0x0010_0000;

/// The part of an ID that denotes a system register.
const SYSTEM: u64 = 0x0013_0000;

/// The part of an ID that denotes the size of a cache (`KVM_REG_ARM_DEMUX`).
const CACHE_SIZES: u64 = 0x0011_0000;

/// The part of an ID that denotes a property of the firmware, such as the version of PSCI
/// (`KVM_REG_ARM_FW`).
const FIRMWARE: u64 = 0x0014_0000;

/// The part of an ID that denotes a set of hypercalls (`KVM_REG_ARM_FW_FEAT_BMAP`).
const FIRMWARE_FEATURES: u64 = 0x0016_0000;

/// The ID of a register. KVM assigns the IDs, and they are part of its stable interface
/// (`Documentation/virt/kvm/api.rst`, `KVM_SET_ONE_REG`).
#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RegisterId(u64);

impl RegisterId {
    /// The general register X0, which contains the first argument of a function.
    pub const X0: Self = Self::core(0);

    /// The stack pointer of user space (`SP_EL0`). The kernel uses it only in handlers of
    /// exceptions.
    pub const USER_STACK_POINTER: Self = Self::core(31);

    /// The program counter.
    pub const PROGRAM_COUNTER: Self = Self::core(32);

    /// The processor state: the exception level, and the masks for interrupts.
    pub const PROCESSOR_STATE: Self = Self::core(33);

    /// The stack pointer of the kernel (`SP_EL1`).
    pub const KERNEL_STACK_POINTER: Self = Self::core(34);

    /// `ELR_EL1`: the address to which the handler of an exception returns.
    pub const EXCEPTION_LINK: Self = Self::core(35);

    /// `SPSR_EL1`: the processor state before an exception.
    pub const SAVED_PROCESSOR_STATE: Self = Self::core(36);

    /// `ESR_EL1`: the cause of an exception.
    pub const EXCEPTION_SYNDROME: Self = Self::system([3, 0, 5, 2, 0]);

    /// `FAR_EL1`: the address whose access has caused an exception.
    pub const FAULT_ADDRESS: Self = Self::system([3, 0, 6, 0, 0]);

    /// `SCTLR_EL1`: the control register of the kernel, which enables paging.
    pub const SYSTEM_CONTROL: Self = Self::system([3, 0, 1, 0, 0]);

    /// `TCR_EL1`: the format of the page tables.
    pub const TRANSLATION_CONTROL: Self = Self::system([3, 0, 2, 0, 2]);

    /// `TTBR0_EL1`: the page table of user space.
    pub const USER_PAGE_TABLE: Self = Self::system([3, 0, 2, 0, 0]);

    /// `TTBR1_EL1`: the page table of the kernel.
    pub const KERNEL_PAGE_TABLE: Self = Self::system([3, 0, 2, 0, 1]);

    /// `VBAR_EL1`: the address of the exception vectors.
    pub const EXCEPTION_VECTORS: Self = Self::system([3, 0, 12, 0, 0]);

    /// `TPIDR_EL0`: the thread pointer of user space.
    pub const USER_THREAD_POINTER: Self = Self::system([3, 3, 13, 0, 2]);

    /// `TPIDR_EL1`: the thread pointer of the kernel, which Linux uses for per-CPU data.
    pub const KERNEL_THREAD_POINTER: Self = Self::system([3, 0, 13, 0, 4]);

    /// `ID_AA64DFR0_EL1`: the debug features, such as the number of breakpoints.
    pub const DEBUG_FEATURES: Self = Self::system([3, 0, 0, 5, 0]);

    /// `MIDR_EL1`: the model and the revision of the processor.
    pub const MAIN_ID: Self = Self::system([3, 0, 0, 0, 0]);

    /// `MPIDR_EL1`: the affinity of the vCPU, which identifies it for PSCI and the interrupt
    /// controller.
    pub const AFFINITY: Self = Self::system([3, 0, 0, 0, 5]);

    /// `CLIDR_EL1`: the types of the caches at each level.
    pub const CACHE_LEVELS: Self = Self::system([3, 1, 0, 0, 1]);

    /// The virtual counter. In the interface of KVM, this register and the comparison value of the
    /// virtual timer (`CNTV_CVAL_EL0`) have each other's encoding.
    pub const VIRTUAL_COUNTER: Self = Self::system([3, 3, 14, 3, 2]);

    /// The physical counter.
    pub const PHYSICAL_COUNTER: Self = Self::system([3, 3, 14, 0, 1]);

    /// The lengths of the scalable vectors, as a set of bits (`KVM_REG_ARM64_SVE_VLS`). Only vCPUs
    /// with SVE have this register.
    pub const VECTOR_LENGTHS: Self = Self(0x6060_0000_0015_ffff);

    /// The status register of the floating-point unit (`FPSR`), which has 32 bits.
    pub const FLOATING_POINT_STATUS: Self = Self(SIZE_32 | CORE | 0xd4);

    /// The control register of the floating-point unit (`FPCR`), which has 32 bits.
    pub const FLOATING_POINT_CONTROL: Self = Self(SIZE_32 | CORE | 0xd5);

    /// Returns the ID of the vector register V0 to V31 with this index, which has 128 bits. A vCPU
    /// with SVE does not have it.
    #[must_use]
    pub const fn vector(index: u64) -> Self {
        Self(SIZE_128 | CORE | (84 + 4 * (index & 31)))
    }

    /// Returns the ID of the scalable vector register Z0 to Z31 with this index. KVM transfers
    /// 2048 bits, the lowest of which are those of the vector register.
    #[must_use]
    pub const fn scalable_vector(index: u64) -> Self {
        Self(SIZE_2048 | SCALABLE_VECTOR | (index & 31) << 5)
    }

    /// Returns the ID that KVM uses for a register.
    #[must_use]
    pub const fn new(number: u64) -> Self {
        Self(number)
    }

    /// Returns the number of the ID in KVM.
    #[must_use]
    pub const fn number(self) -> u64 {
        self.0
    }

    /// Returns the ID of a general register, X0 to X30, or `None` for another index.
    #[must_use]
    pub const fn general(index: u64) -> Option<Self> {
        if index <= 30 {
            Some(Self::core(index))
        } else {
            None
        }
    }

    /// Returns whether the register describes the processor or the firmware, and is constant for a
    /// guest.
    #[must_use]
    pub const fn describes_processor(self) -> bool {
        /// The bits of an ID that denote the group of the register (`KVM_REG_ARM_COPROC_MASK`).
        const GROUP: u64 = 0x0fff_0000;

        match self.0 & GROUP {
            FIRMWARE | FIRMWARE_FEATURES | CACHE_SIZES => true,
            // The registers with `op0` = 3 and `CRn` = 0 identify the processor. The only writable
            // one is `CSSELR_EL1`, with `op1` = 2.
            SYSTEM => {
                let (op0, op1, crn) = (self.0 >> 14 & 3, self.0 >> 11 & 7, self.0 >> 7 & 0xf);
                matches!((op0, op1, crn), (3, 0 | 1 | 3..=7, 0))
            }
            _ => false,
        }
    }

    /// Returns the ID of a 64-bit core register, by its index in the structure `kvm_regs`.
    const fn core(index: u64) -> Self {
        // KVM counts in units of 32 bits.
        Self(SIZE_64 | CORE | index << 1)
    }

    /// Returns the ID of a system register with this encoding: `op0`, `op1`, `CRn`, `CRm`, `op2`.
    const fn system([op0, op1, crn, crm, op2]: [u64; 5]) -> Self {
        Self(SIZE_64 | SYSTEM | op0 << 14 | op1 << 11 | crn << 7 | crm << 3 | op2)
    }
}

/// A register that describes features of the processor, by the variable part of its encoding.
/// `op0` is 3, and `op1` and `CRn` are 0.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FeatureRegister {
    /// `CRm`, from 0 to 7.
    crm: u8,
    /// `op2`, from 0 to 7.
    op2: u8,
}

impl FeatureRegister {
    /// Returns the register with this encoding. Each number has 3 bits.
    #[must_use]
    pub const fn new(crm: u8, op2: u8) -> Self {
        Self {
            crm: crm & 7,
            op2: op2 & 7,
        }
    }

    /// Returns the position of the register in the lists of KVM (`KVM_ARM_FEATURE_ID_RANGE_IDX`).
    #[must_use]
    pub fn index(self) -> usize {
        usize::from(self.crm << 3 | self.op2)
    }
}

impl From<FeatureRegister> for RegisterId {
    fn from(register: FeatureRegister) -> Self {
        Self::system([3, 0, 0, register.crm.into(), register.op2.into()])
    }
}

impl Display for RegisterId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:#x}", self.0)
    }
}

impl Debug for RegisterId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(self, formatter)
    }
}

/// The JSON representation is a string in hexadecimal notation, because the parts of an ID are
/// ranges of bits.
impl Serialize for RegisterId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for RegisterId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let digits = text.strip_prefix("0x");
        let number = digits.and_then(|digits| u64::from_str_radix(digits, 16).ok());
        number
            .map(Self)
            .ok_or_else(|| de::Error::custom("a register ID must be a hexadecimal number"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_constant_registers_describe_the_processor() {
        let constant = [
            RegisterId::MAIN_ID,
            RegisterId::AFFINITY,
            RegisterId::DEBUG_FEATURES,
            RegisterId::CACHE_LEVELS,
            FeatureRegister::new(7, 7).into(),
            // `CTR_EL0`, the first cache, the version of PSCI and the standard hypercalls.
            RegisterId::system([3, 3, 0, 0, 1]),
            RegisterId::new(0x6020_0000_0011_0000),
            RegisterId::new(0x6030_0000_0014_0000),
            RegisterId::new(0x6030_0000_0016_0000),
        ];
        assert!(constant.iter().all(|id| id.describes_processor()));
        let changing = [
            RegisterId::X0,
            RegisterId::SYSTEM_CONTROL,
            RegisterId::VECTOR_LENGTHS,
            RegisterId::scalable_vector(0),
            // `CSSELR_EL1` and `MDSCR_EL1`.
            RegisterId::system([3, 2, 0, 0, 0]),
            RegisterId::system([2, 0, 0, 2, 2]),
        ];
        assert!(!changing.iter().any(|id| id.describes_processor()));
    }

    #[test]
    fn ids_have_the_values_of_the_kvm_interface() {
        // `KVM_REG_ARM_TIMER_CNT` and `KVM_REG_ARM_PTIMER_CNT`.
        assert_eq!(RegisterId::VIRTUAL_COUNTER.number(), 0x6030_0000_0013_df1a);
        assert_eq!(RegisterId::PHYSICAL_COUNTER.number(), 0x6030_0000_0013_df01);
        assert_eq!(RegisterId::AFFINITY.number(), 0x6030_0000_0013_c005);
        assert_eq!(RegisterId::PROGRAM_COUNTER.number(), 0x6030_0000_0010_0040);
        assert_eq!(RegisterId::vector(1).number(), 0x6040_0000_0010_0058);
        let status = RegisterId::FLOATING_POINT_STATUS;
        assert_eq!(status.number(), 0x6020_0000_0010_00d4);
        let control = RegisterId::FLOATING_POINT_CONTROL;
        assert_eq!(control.number(), 0x6020_0000_0010_00d5);
        let scalable = RegisterId::scalable_vector(31);
        assert_eq!(scalable.number(), 0x6080_0000_0015_03e0);
        // `ID_AA64ISAR1_EL1`.
        let instructions = FeatureRegister::new(6, 1);
        assert_eq!(
            RegisterId::from(instructions).number(),
            0x6030_0000_0013_c031
        );
        assert_eq!(instructions.index(), 49);
    }

    #[test]
    fn an_id_is_a_hexadecimal_string_in_json() {
        let json = "\"0x6030000000100000\"";
        assert_eq!(serde_json::to_string(&RegisterId::X0).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<RegisterId>(json).unwrap(),
            RegisterId::X0
        );
        for invalid in ["1", "\"6030\"", "\"0x\"", "\"0x1ffffffffffffffff\""] {
            assert!(serde_json::from_str::<RegisterId>(invalid).is_err());
        }
    }
}
