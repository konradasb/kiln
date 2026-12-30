//! The description of an exception by the processor (`ESR_EL2`).
//!
//! The guest controls the instruction, and therefore most of the bits.

/// The cause of an exception that the guest has caused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Cause {
    /// The guest waits for an interrupt or an event. The framework normally handles this itself.
    Wait,
    /// A call of the firmware.
    FirmwareCall {
        /// The instruction.
        instruction: CallInstruction,
        /// The constant in the instruction.
        immediate: u16,
    },
    /// An access to a system register that the framework does not implement.
    SystemRegister(SystemRegisterAccess),
    /// The guest executes an address without memory.
    InstructionAbort {
        /// Whether the failed access is that of the processor to the page table of the guest.
        is_page_table_walk: bool,
    },
    /// The guest accesses an address without memory, or writes read-only memory.
    DataAbort(DataAbort),
    /// Any other instruction that the guest must not use.
    Other,
}

/// The instruction of a firmware call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CallInstruction {
    /// `HVC`. The program counter is that of the next instruction.
    Hypervisor,
    /// `SMC`. The program counter is that of the instruction itself.
    SecureMonitor,
}

/// An access to a system register.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SystemRegisterAccess {
    /// The register, in the encoding of [`Register::System`](crate::registers::Register).
    pub(crate) register: u16,
    /// The general register with the value, from 0 to 31. Number 31 is always 0.
    pub(crate) general: u32,
    /// Whether the guest reads the system register.
    pub(crate) is_read: bool,
}

/// A failed access to memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DataAbort {
    /// Whether the access is a write. The processor reports cache maintenance as a write.
    pub(crate) is_write: bool,
    /// Whether the failed access is that of the processor to the page table of the guest.
    pub(crate) is_page_table_walk: bool,
    /// The instruction.
    pub(crate) access: DataAccess,
}

/// The instruction of a failed access.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DataAccess {
    /// A load of a general register.
    Load(Load),
    /// A store of a general register.
    Store {
        /// The general register with the value, from 0 to 31. Number 31 is always 0.
        general: u32,
        /// The size of the access in bytes: 1, 2, 4 or 8.
        size: usize,
    },
    /// An instruction for the caches, which has no effect on a device.
    CacheMaintenance,
    /// An access that the processor does not describe, such as that of several registers. The page
    /// table of the guest can also be the cause.
    Undescribed,
}

/// A load of a general register.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Load {
    /// The general register, from 0 to 31. A value for number 31 is discarded.
    pub(crate) general: u32,
    /// The size of the access in bytes: 1, 2, 4 or 8.
    pub(crate) size: usize,
    /// Whether the highest bit of the value fills the rest of the register.
    pub(crate) is_signed: bool,
    /// Whether the register has 64 bits. The upper half of the register is otherwise cleared.
    pub(crate) is_wide: bool,
}

impl Load {
    /// Returns the value of the register for this data. Only the first `size` bytes are relevant.
    pub(crate) fn extend(self, data: [u8; 8]) -> u64 {
        let [a, b, c, d, ..] = data;
        let value = match (self.size, self.is_signed) {
            (1, false) => a.into(),
            (1, true) => i64::from(a.cast_signed()).cast_unsigned(),
            (2, false) => u16::from_le_bytes([a, b]).into(),
            (2, true) => i64::from(i16::from_le_bytes([a, b])).cast_unsigned(),
            (4, false) => u32::from_le_bytes([a, b, c, d]).into(),
            (4, true) => i64::from(i32::from_le_bytes([a, b, c, d])).cast_unsigned(),
            _ => u64::from_le_bytes(data),
        };
        if self.is_wide || self.size == 8 {
            value
        } else {
            value & u64::from(u32::MAX)
        }
    }
}

impl Cause {
    /// Decodes a syndrome.
    pub(crate) fn of(syndrome: u64) -> Self {
        match field(syndrome, 26, 6) {
            0x01 => Self::Wait,
            0x16 => Self::FirmwareCall {
                instruction: CallInstruction::Hypervisor,
                immediate: immediate(syndrome),
            },
            0x17 => Self::FirmwareCall {
                instruction: CallInstruction::SecureMonitor,
                immediate: immediate(syndrome),
            },
            0x18 => Self::SystemRegister(SystemRegisterAccess::of(syndrome)),
            0x20 => Self::InstructionAbort {
                is_page_table_walk: field(syndrome, 7, 1) == 1,
            },
            0x24 => Self::DataAbort(DataAbort::of(syndrome)),
            _ => Self::Other,
        }
    }
}

impl SystemRegisterAccess {
    /// Decodes the syndrome of an access to a system register.
    fn of(syndrome: u64) -> Self {
        let (op0, op1) = (field(syndrome, 20, 2), field(syndrome, 14, 3));
        let (crn, crm) = (field(syndrome, 10, 4), field(syndrome, 1, 4));
        let op2 = field(syndrome, 17, 3);
        let register = op0 << 14 | op1 << 11 | crn << 7 | crm << 3 | op2;
        Self {
            register: u16::try_from(register).unwrap_or_default(),
            general: field(syndrome, 5, 5),
            is_read: field(syndrome, 0, 1) == 1,
        }
    }
}

impl DataAbort {
    /// Decodes the syndrome of a failed access to memory.
    fn of(syndrome: u64) -> Self {
        let flag = |bit| field(syndrome, bit, 1) == 1;
        let (is_described, is_maintenance) = (flag(24), flag(8));
        let (is_page_table_walk, is_write) = (flag(7), flag(6));
        let general = field(syndrome, 16, 5);
        let size = 1 << field(syndrome, 22, 2);
        let access = if is_page_table_walk {
            DataAccess::Undescribed
        } else if is_maintenance {
            DataAccess::CacheMaintenance
        } else if !is_described {
            DataAccess::Undescribed
        } else if is_write {
            DataAccess::Store { general, size }
        } else {
            DataAccess::Load(Load {
                general,
                size,
                is_signed: flag(21),
                is_wide: flag(15),
            })
        };
        Self {
            is_write,
            is_page_table_walk,
            access,
        }
    }
}

/// Returns the constant of a call instruction.
fn immediate(syndrome: u64) -> u16 {
    u16::try_from(field(syndrome, 0, 16)).unwrap_or_default()
}

/// Returns a field of at most 16 bits.
fn field(syndrome: u64, lowest_bit: u32, width: u32) -> u32 {
    let value = syndrome.unbounded_shr(lowest_bit) & !u64::MAX.unbounded_shl(width);
    u32::try_from(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Returns the cause for a class and the specific part of a syndrome.
    fn cause(class: u64, specific: u64) -> Cause {
        Cause::of(class << 26 | 1 << 25 | specific)
    }

    #[test]
    fn accesses_of_real_instructions_are_decoded() {
        // Each value is from a guest on Apple M4.
        let word = Load {
            general: 1,
            size: 8,
            is_signed: false,
            is_wide: true,
        };
        let signed_byte = Load {
            general: 3,
            size: 1,
            is_signed: true,
            is_wide: false,
        };
        let aborts = [
            (0x1c1_8005, false, DataAccess::Load(word)), // ldr x1, [x9, #8]
            (0x123_0005, false, DataAccess::Load(signed_byte)), // ldrsb w3, [x9, #3]
            (0x145, true, DataAccess::CacheMaintenance), // dc ivac, x9
            (0x5, false, DataAccess::Undescribed),       // ldp x1, x2, [x9]
        ];
        for (specific, is_write, access) in aborts {
            let abort = DataAbort {
                is_write,
                is_page_table_walk: false,
                access,
            };
            assert_eq!(cause(0x24, specific), Cause::DataAbort(abort));
        }
        let status = SystemRegisterAccess {
            register: 0x808c,
            general: 2,
            is_read: true,
        };
        assert_eq!(cause(0x18, 0x28_0443), Cause::SystemRegister(status)); // mrs x2, oslsr_el1
        let call = Cause::FirmwareCall {
            instruction: CallInstruction::Hypervisor,
            immediate: 7,
        };
        assert_eq!(cause(0x16, 7), call); // hvc #7
    }

    #[test]
    fn a_fault_of_the_page_table_is_no_access_of_a_device() {
        let walk = 1 << 24 | 1 << 7 | 5;
        let abort = DataAbort {
            is_write: false,
            is_page_table_walk: true,
            access: DataAccess::Undescribed,
        };
        assert_eq!(cause(0x24, walk), Cause::DataAbort(abort));
        for (specific, is_page_table_walk) in [(1 << 7 | 0xd, true), (0xd, false)] {
            let abort = Cause::InstructionAbort { is_page_table_walk };
            assert_eq!(cause(0x20, specific), abort);
        }
    }

    #[test]
    fn loads_extend_their_value() {
        let load = |size, is_signed, is_wide| Load {
            general: 0,
            size,
            is_signed,
            is_wide,
        };
        let data = [0x80, 0xff, 0xff, 0xff, 1, 2, 3, 4];
        let expected = [
            (load(1, false, true), 0x80),
            (load(1, true, true), 0xffff_ffff_ffff_ff80),
            (load(1, true, false), 0xffff_ff80),
            (load(2, false, false), 0xff80),
            (load(4, false, false), 0xffff_ff80),
            (load(4, true, true), 0xffff_ffff_ffff_ff80),
            (load(8, false, true), 0x0403_0201_ffff_ff80),
        ];
        for (load, value) in expected {
            assert_eq!(load.extend(data), value, "{load:?}");
        }
    }

    proptest! {
        #[test]
        fn every_syndrome_has_valid_operands(syndrome: u64) {
            match Cause::of(syndrome) {
                Cause::SystemRegister(SystemRegisterAccess { general, .. }) => {
                    prop_assert!(general < 32);
                }
                Cause::DataAbort(DataAbort {
                    access:
                        DataAccess::Load(Load { general, size, .. })
                        | DataAccess::Store { general, size },
                    ..
                }) => {
                    prop_assert!(general < 32);
                    prop_assert!([1, 2, 4, 8].contains(&size));
                }
                _ => {}
            }
        }
    }
}
