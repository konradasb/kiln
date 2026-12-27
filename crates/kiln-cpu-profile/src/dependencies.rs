//! Dependencies between CPU features.
//!
//! A guest with AVX2 but without AVX is inconsistent, and kernels handle this case differently. The
//! dependencies are those of Linux (`arch/x86/kernel/cpu/cpuid-deps.c`), and those of instructions
//! that Linux itself does not use.

use crate::FeatureSet;

/// The components of the extended state (XCR0), with the feature of each. The first two components
/// are always present.
const STATE_COMPONENTS: [(u32, &str); 9] = [
    (2, "avx"),
    (3, "mpx"),
    (4, "mpx"),
    (5, "avx512f"),
    (6, "avx512f"),
    (7, "avx512f"),
    (9, "pku"),
    (17, "amx_tile"),
    (18, "amx_tile"),
];

/// Features with their dependencies.
const DEPENDENCIES: &[(&str, &str)] = &[
    ("fxsr", "fpu"),
    ("xsaveopt", "xsave"),
    ("xsavec", "xsave"),
    ("xsaves", "xsave"),
    ("avx", "xsave"),
    ("pku", "xsave"),
    ("mpx", "xsave"),
    ("xgetbv1", "xsave"),
    ("apx", "xsave"),
    ("cmov", "fxsr"),
    ("mmx", "fxsr"),
    ("mmxext", "mmx"),
    ("fxsr_opt", "fxsr"),
    ("xsave", "fxsr"),
    ("sse", "fxsr"),
    ("sse2", "sse"),
    ("pni", "sse2"),
    ("sse4_1", "sse2"),
    ("sse4_2", "sse2"),
    ("pclmulqdq", "sse2"),
    ("ssse3", "sse2"),
    ("f16c", "sse2"),
    ("aes", "sse2"),
    ("sha_ni", "sse2"),
    ("gfni", "sse2"),
    ("avx_vnni", "avx"),
    ("fma", "avx"),
    ("vaes", "avx"),
    ("vpclmulqdq", "avx"),
    ("avx2", "avx"),
    ("avx512f", "avx"),
    ("avx512ifma", "avx512f"),
    ("avx512pf", "avx512f"),
    ("avx512er", "avx512f"),
    ("avx512cd", "avx512f"),
    ("avx512dq", "avx512f"),
    ("avx512bw", "avx512f"),
    ("avx512vl", "avx512f"),
    ("avx512vbmi", "avx512f"),
    ("avx512_vbmi2", "avx512vl"),
    ("avx512_vnni", "avx512vl"),
    ("avx512_bitalg", "avx512vl"),
    ("avx512_4vnniw", "avx512f"),
    ("avx512_4fmaps", "avx512f"),
    ("avx512_vpopcntdq", "avx512f"),
    ("avx512_vp2intersect", "avx512vl"),
    ("avx512_bf16", "avx512vl"),
    ("avx512_fp16", "avx512bw"),
    ("enqcmd", "xsaves"),
    ("sgx_lc", "sgx"),
    ("xfd", "xsaves"),
    ("xfd", "xgetbv1"),
    ("amx_tile", "xfd"),
    ("amx_fp16", "amx_tile"),
    ("amx_bf16", "amx_tile"),
    ("amx_int8", "amx_tile"),
    ("shstk", "xsaves"),
    ("fred", "lkgs"),
    ("amx_complex", "amx_tile"),
    ("avx_vnni_int8", "avx2"),
    ("avx_ne_convert", "avx2"),
    ("avx_vnni_int16", "avx2"),
    ("avx_ifma", "avx2"),
    ("avx10", "avx512f"),
    ("sha512", "avx"),
    ("sm3", "avx"),
    ("sm4", "avx"),
];

/// Returns the features and all features that depend on them.
pub(crate) fn with_dependents(features: FeatureSet) -> FeatureSet {
    let mut all = features;
    loop {
        let mut next = all;
        for (feature, needed) in DEPENDENCIES {
            if next.contains(&FeatureSet::named([*needed])) {
                next = next | FeatureSet::named([*feature]);
            }
        }
        if next == all {
            return all;
        }
        all = next;
    }
}

/// Returns the features without those whose dependencies are not in the set. An outer hypervisor
/// can offer such a set.
pub(crate) fn with_needs_met(features: FeatureSet) -> FeatureSet {
    let mut set = features;
    while let Some((feature, _)) = first_unmet(&set) {
        set = set.without(&FeatureSet::named([feature]));
    }
    set
}

/// Returns a feature with a dependency that is not in the set, and that dependency.
pub(crate) fn first_unmet(features: &FeatureSet) -> Option<(&'static str, &'static str)> {
    let has = |name| features.contains(&FeatureSet::named([name]));
    let mut dependencies = DEPENDENCIES.iter().copied();
    dependencies.find(|(feature, needed)| has(feature) && !has(needed))
}

/// Returns the components of the extended state that these features use, and the two that are
/// always present, as a mask for XCR0.
pub(crate) fn state_components(features: &FeatureSet) -> u32 {
    let used = STATE_COMPONENTS
        .iter()
        .filter(|(_, name)| features.contains(&FeatureSet::named([*name])));
    used.fold(0b11, |mask, (bit, _)| mask | 1 << bit)
}

/// Returns the components of the extended state that belong to a known feature outside the set.
pub(crate) fn unused_state_components(features: &FeatureSet) -> u32 {
    let known = STATE_COMPONENTS.iter();
    known.fold(0, |mask, (bit, _)| mask | 1 << bit) & !state_components(features)
}
