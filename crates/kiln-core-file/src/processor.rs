//! The registers of a CPU, in the order of the core files of Linux.

/// The architecture of the guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Machine {
    /// 64-bit x86.
    X86_64,
    /// 64-bit Arm.
    Aarch64,
}

impl Machine {
    /// Returns the number in the header.
    pub(crate) fn number(self) -> u16 {
        match self {
            Self::X86_64 => 62,
            Self::Aarch64 => 183,
        }
    }
}

/// The registers of a CPU, in the order of the structure `user_regs_struct` of Linux.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Registers {
    /// `r15`, `r14`, `r13`, `r12`, `rbp`, `rbx`, `r11`, `r10`, `r9`, `r8`, `rax`, `rcx`, `rdx`,
    /// `rsi`, `rdi`, `orig_rax`, `rip`, `cs`, `eflags`, `rsp`, `ss`, `fs_base`, `gs_base`, `ds`,
    /// `es`, `fs` and `gs`.
    X86_64([u64; 27]),
    /// `x0` to `x30`, `sp`, `pc` and `pstate`.
    Aarch64([u64; 34]),
}

impl Registers {
    /// Returns the values.
    pub(crate) fn values(&self) -> &[u64] {
        match self {
            Self::X86_64(values) => values,
            Self::Aarch64(values) => values,
        }
    }
}
