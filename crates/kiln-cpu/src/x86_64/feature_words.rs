//! Conversion between CPUID leaves and feature sets.

use kiln_cpu_profile::{ALIASES, CpuVendor, FeatureSet, FeatureWord, Half, Place, Register};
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

/// Returns the features of a processor with these leaves. `arch_capabilities` is the value of
/// `IA32_ARCH_CAPABILITIES`, and is ignored if the processor does not have this register.
pub(super) fn read(table: &CpuidTable, arch_capabilities: u64) -> FeatureSet {
    let has_arch_capabilities = has_arch_capabilities(table);
    FeatureSet::read(|place| match place {
        Place::Cpuid {
            function,
            index,
            register,
        } => {
            // A processor returns zeros for an unsupported leaf.
            let leaf = table.answer(*function, *index);
            leaf.map_or(0, |leaf| *register_of(&mut leaf.clone(), *register))
        }
        Place::Capabilities(half) if has_arch_capabilities => half_of(arch_capabilities, *half),
        Place::Capabilities(_) => 0,
    })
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

/// Returns one half of a 64-bit register.
fn half_of(register: u64, half: Half) -> u32 {
    let [low, high] = [register, register >> 32].map(|part| part & u64::from(u32::MAX));
    let part = match half {
        Half::Low => low,
        Half::High => high,
    };
    u32::try_from(part).unwrap_or(u32::MAX)
}

/// Returns a 64-bit register with these bits in one half.
fn in_half(bits: u32, half: Half) -> u64 {
    match half {
        Half::Low => u64::from(bits),
        Half::High => u64::from(bits) << 32,
    }
}
