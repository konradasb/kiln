//! Conversion between CPUID leaves and feature sets.

use kiln_cpu_profile::{
    ALIASES, CpuVendor, DetectedProcessor, FeatureSet, FeatureWord, Half, Place, Register,
};
use kiln_hypervisor::CpuidLeaf;

use crate::x86_64::cpuid_table::{CpuidTable, clear_bits, set_bits};
use crate::x86_64::features::{AMD_FEATURES, FEATURES, MORE_FEATURES};

/// The feature bit for the register `IA32_ARCH_CAPABILITIES`.
const HAS_ARCH_CAPABILITIES: u32 = 1 << 29;

/// Returns whether the processor has the register `IA32_ARCH_CAPABILITIES`.
pub(super) fn has_arch_capabilities(table: &CpuidTable) -> bool {
    let features = table.answer(MORE_FEATURES, Some(0));
    features.is_some_and(|leaf| leaf.edx & HAS_ARCH_CAPABILITIES != 0)
}

/// Returns the processor that a guest with these leaves detects. `arch_capabilities` is the value
/// of `IA32_ARCH_CAPABILITIES`, and is ignored if the leaves do not declare this register.
pub(super) fn detect(table: &CpuidTable, arch_capabilities: Option<u64>) -> DetectedProcessor {
    let answer = |function, index| {
        let leaf = table.answer(function, index)?;
        Some([leaf.eax, leaf.ebx, leaf.ecx, leaf.edx])
    };
    DetectedProcessor::read(answer, arch_capabilities)
}

/// Removes features from a processor, and adds others.
pub(super) fn change(
    table: &mut CpuidTable,
    arch_capabilities: &mut u64,
    removed: &FeatureSet,
    added: &FeatureSet,
) {
    for ((FeatureWord { place, .. }, removed), (_, added)) in removed.words().zip(added.words()) {
        match place {
            Place::Cpuid {
                function,
                index,
                register,
            } => table.change(*function, |leaf| {
                if leaf.index == *index {
                    let word = register_of(leaf, *register);
                    clear_bits(word, removed);
                    set_bits(word, added);
                }
            }),
            Place::Capabilities(half) => {
                *arch_capabilities &= !in_half(removed, *half);
                *arch_capabilities |= in_half(added, *half);
            }
        }
    }
    if table.vendor() == CpuVendor::Amd {
        repeat_features(table);
    }
}

/// Updates the basic features that AMD's leaf duplicates, as on every AMD processor.
fn repeat_features(table: &mut CpuidTable) {
    let features = table.answer(FEATURES, None).map_or(0, |leaf| leaf.edx);
    table.change(AMD_FEATURES, |leaf| {
        leaf.edx &= features | !ALIASES;
    });
}

/// Returns a register of a leaf.
fn register_of(leaf: &mut CpuidLeaf, register: Register) -> &mut u32 {
    match register {
        Register::Eax => &mut leaf.eax,
        Register::Ebx => &mut leaf.ebx,
        Register::Ecx => &mut leaf.ecx,
        Register::Edx => &mut leaf.edx,
    }
}

/// Returns a 64-bit register with these bits in one half.
fn in_half(bits: u32, half: Half) -> u64 {
    match half {
        Half::Low => u64::from(bits),
        Half::High => u64::from(bits) << 32,
    }
}
