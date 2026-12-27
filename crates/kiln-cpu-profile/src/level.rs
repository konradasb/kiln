//! The x86-64 microarchitecture levels, as sets of guest features.
//!
//! The [x86-64 psABI](https://gitlab.com/x86-psABIs/x86-64-ABI) defines the levels for programs. A
//! guest kernel needs further features, such as paging features and the interfaces for mitigations.
//! Each level therefore has two lists:
//!
//! - *Required* features are those of the psABI, and those that every 64-bit kernel expects. A host
//!   that lacks one cannot run the guest.
//! - *Optional* features are enabled if the host has them. The first processors of a level lack
//!   some of them, and microcode, KVM or an outer hypervisor can hide any of them. They include the
//!   mitigations: a host without the microcode update can run the guest, but not protect it.
//!
//! All other features are hidden, including those of newer processors of the level.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CpuVendor, FeatureSet};

/// A microarchitecture level of x86-64.
#[derive(
    Clone, Copy, Debug, Deserialize, Eq, JsonSchema, Ord, PartialEq, PartialOrd, Serialize,
)]
pub enum CpuLevel {
    /// SSE4.2 and POPCNT: processors since about 2009.
    #[serde(rename = "x86-64-v2")]
    V2,
    /// AVX2, BMI and FMA: Intel since Haswell, AMD since Zen.
    #[serde(rename = "x86-64-v3")]
    V3,
    /// AVX-512: Intel servers since Skylake, AMD since Zen 4.
    #[serde(rename = "x86-64-v4")]
    V4,
}

/// The features that a level adds to the previous one.
struct Additions {
    /// The level.
    level: CpuLevel,
    /// The required features.
    required: &'static [&'static str],
    /// The optional features.
    optional: &'static [&'static str],
    /// The optional features of Intel processors.
    optional_on_intel: &'static [&'static str],
    /// The optional features of AMD processors.
    optional_on_amd: &'static [&'static str],
}

/// All levels, lowest first.
const LEVELS: [Additions; 3] = [
    Additions {
        level: CpuLevel::V2,
        required: &[
            "fpu", "de", "pse", "tsc", "msr", "pae", "mce", "cx8", "apic", "sep", "mtrr", "pge",
            "mca", "cmov", "pat", "pse36", "clflush", "mmx", "fxsr", "sse", "sse2", "syscall",
            "nx", "lm", "pni", "ssse3", "cx16", "sse4_1", "sse4_2", "popcnt", "lahf_lm",
        ],
        optional: &[
            // Features of every processor of the level.
            "vme",
            "x2apic",
            "constant_tsc",
            "aes",
            "pclmulqdq",
            "rdtscp",
            "pdpe1gb",
            // Protection of the guest kernel.
            "smep",
            "smap",
            "umip",
            // Mitigations, and features that report that no mitigation is necessary.
            "spec_ctrl",
            "intel_stibp",
            "spec_ctrl_ssbd",
            "md_clear",
            "flush_l1d",
            "srbds_ctrl",
            "arch_capabilities",
            "intel_psfd",
            "ipred_ctrl",
            "rrsba_ctrl",
            "ddpd_u",
            "bhi_ctrl",
            "mcdt_no",
            "amd_ibpb",
            "amd_ibrs",
            "amd_stibp",
            "amd_stibp_always_on",
            "amd_ibrs_same_mode",
            "amd_ssbd",
            "virt_ssbd",
            "amd_ssb_no",
            "amd_psfd",
            "btc_no",
            "amd_ibpb_ret",
            "lfence_rdtsc",
            "verw_clear",
            "sbpb",
            "ibpb_brtype",
            "srso_no",
            "srso_user_kernel_no",
            "tsa_sq_no",
            "tsa_l1_no",
            // KVM paravirtualization.
            "kvm_clocksource",
            "kvm_nop_io_delay",
            "kvm_clocksource2",
            "kvm_async_pf",
            "kvm_steal_time",
            "kvm_pv_eoi",
            "kvm_pv_unhalt",
            "kvm_pv_tlb_flush",
            "kvm_async_pf_vmexit",
            "kvm_pv_send_ipi",
            "kvm_poll_control",
            "kvm_pv_sched_yield",
            "kvm_async_pf_int",
            "kvm_msi_ext_dest_id",
            "kvm_clocksource_stable",
        ],
        optional_on_intel: &["ss", "pcid"],
        optional_on_amd: &["mmxext", "fxsr_opt", "cr8_legacy", "sse4a", "misalignsse"],
    },
    Additions {
        level: CpuLevel::V3,
        required: &[
            "xsave", "avx", "avx2", "bmi1", "bmi2", "f16c", "fma", "abm", "movbe",
        ],
        optional: &["xsaveopt", "rdrand", "fsgsbase"],
        optional_on_intel: &["invpcid", "erms", "tsc_adjust"],
        optional_on_amd: &["3dnowprefetch"],
    },
    Additions {
        level: CpuLevel::V4,
        required: &["avx512f", "avx512bw", "avx512cd", "avx512dq", "avx512vl"],
        optional: &[
            "xsavec",
            "xgetbv1",
            "xsaves",
            "clflushopt",
            "clwb",
            "adx",
            "rdseed",
            "pku",
            "3dnowprefetch",
            "pcid",
            "invpcid",
            "erms",
        ],
        optional_on_intel: &[],
        optional_on_amd: &[],
    },
];

impl CpuLevel {
    /// Returns the name of the level in a spec.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::V2 => "x86-64-v2",
            Self::V3 => "x86-64-v3",
            Self::V4 => "x86-64-v4",
        }
    }

    /// Returns the level with this name.
    #[must_use]
    pub fn of_name(name: &str) -> Option<Self> {
        let mut levels = LEVELS.iter().map(|additions| additions.level);
        levels.find(|level| level.name() == name)
    }

    /// Returns the required features.
    #[must_use]
    pub fn required(self) -> FeatureSet {
        self.collect(|level| level.required)
    }

    /// Returns the optional features.
    pub(crate) fn optional(self, vendor: CpuVendor) -> FeatureSet {
        self.collect(|level| level.optional)
            | self.collect(|level| match vendor {
                CpuVendor::Intel => level.optional_on_intel,
                CpuVendor::Amd => level.optional_on_amd,
            })
    }

    /// Returns the features in one list of this level and all lower ones.
    fn collect(self, list: impl Fn(&Additions) -> &'static [&'static str]) -> FeatureSet {
        let levels = LEVELS.iter().filter(|additions| additions.level <= self);
        FeatureSet::named(levels.flat_map(list).copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_is_that_of_a_feature() {
        for level in &LEVELS {
            let lists = [
                level.required,
                level.optional,
                level.optional_on_intel,
                level.optional_on_amd,
            ];
            for name in lists.concat() {
                assert!(FeatureSet::of_name(name).is_some(), "{name}");
            }
            assert_eq!(CpuLevel::of_name(level.level.name()), Some(level.level));
        }
        assert_eq!(CpuLevel::of_name("x86-64-v1"), None);
    }

    #[test]
    fn a_level_contains_all_dependencies() {
        for vendor in [CpuVendor::Intel, CpuVendor::Amd] {
            for level in [CpuLevel::V2, CpuLevel::V3, CpuLevel::V4] {
                let all = level.required() | level.optional(vendor);
                assert_eq!(crate::dependencies::first_unmet(&all), None);
                assert_eq!(crate::dependencies::first_unmet(&level.required()), None);
            }
        }
    }
}
