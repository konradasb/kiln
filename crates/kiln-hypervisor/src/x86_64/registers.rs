//! The registers of an x86-64 vCPU, independent of the hypervisor.

use serde::{Deserialize, Serialize};

/// The general registers.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[expect(missing_docs, reason = "each is named as in the processor's manual")]
pub struct GeneralRegisters {
    pub rax: u64,
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rsp: u64,
    pub rbp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub rip: u64,
    pub rflags: u64,
}

/// The floating-point and vector registers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtendedRegisters {
    /// The register XCR0, whose bits are the parts of the registers that the guest has enabled.
    pub control: u64,
    /// The values, in the standard format of the instruction `xsave`.
    pub area: Vec<u8>,
}

/// The segment registers, descriptor tables and control registers.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[expect(missing_docs, reason = "each is named as in the processor's manual")]
pub struct SystemRegisters {
    pub cs: Segment,
    pub ds: Segment,
    pub es: Segment,
    pub fs: Segment,
    pub gs: Segment,
    pub ss: Segment,
    pub tr: Segment,
    pub ldt: Segment,
    pub gdt: DescriptorTable,
    pub idt: DescriptorTable,
    pub cr0: u64,
    pub cr2: u64,
    pub cr3: u64,
    pub cr4: u64,
    pub cr8: u64,
    pub efer: u64,
    pub apic_base: u64,
}

/// A segment register, including its hidden part.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    /// The base address.
    pub base: u64,
    /// The last valid offset in bytes.
    pub limit: u32,
    /// The visible part of the register.
    pub selector: u16,
    /// The bits 40 to 47 and 52 to 55 of the descriptor, without a gap: the type, S, DPL and P,
    /// then AVL, L, D/B and G. A segment without the bit P (present) is unusable.
    pub attributes: u16,
}

/// The location of a descriptor table.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DescriptorTable {
    /// The linear address in the guest.
    pub base: u64,
    /// The last valid offset in bytes.
    pub limit: u16,
}

/// The result of the instruction `cpuid` for one input.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[expect(missing_docs, reason = "the registers are named as in the manual")]
pub struct CpuidLeaf {
    /// The input in EAX.
    pub function: u32,
    /// The input in ECX, if the result of the function depends on it.
    pub index: Option<u32>,
    pub eax: u32,
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
}

/// The register `IA32_BIOS_SIGN_ID`, or `PATCH_LEVEL` on AMD: the revision of the microcode.
pub const MICROCODE_REVISION: u32 = 0x8b;

/// The register `IA32_ARCH_CAPABILITIES`, which lists the vulnerabilities that do not affect the
/// processor.
pub const ARCH_CAPABILITIES: u32 = 0x10a;

/// A model-specific register with its value.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRegister {
    /// The index of the register.
    pub index: u32,
    /// The value.
    pub value: u64,
}
