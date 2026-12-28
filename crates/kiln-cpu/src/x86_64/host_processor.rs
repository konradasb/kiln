//! The processor that a host offers to guests, and its restriction to a CPU profile.

use kiln_cpu_profile::{CpuArchitecture, CpuProfile, CpuSignature, FeatureSet};
use kiln_hypervisor::{CpuidLeaf, Hypervisor, HypervisorError};
use thiserror::Error;

use crate::x86_64::cpuid_table::{CpuidTable, put};
use crate::x86_64::features::{self, ADDRESS_SIZES, AMD_FEATURES, AMD_VIRTUALIZATION, FEATURES};
use crate::x86_64::{OptionalFeatures, Visibility, extended_state, feature_words};

/// CPUID functions that describe the details of one feature, with the name of the feature.
const DETAILS: [(u32, &str); 6] = [
    (0x12, "sgx"),
    (0x14, "intel_pt"),
    (0x1d, "amx_tile"),
    (0x1e, "amx_tile"),
    (0x24, "avx10"),
    (AMD_VIRTUALIZATION, "svm"),
];

/// The processor features that a host offers to guests.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostProcessor {
    /// The CPUID leaves that KVM supports.
    pub(super) cpuid: Vec<CpuidLeaf>,
    /// The value of `IA32_ARCH_CAPABILITIES`.
    pub(super) arch_capabilities: u64,
    /// The microcode revision, if KVM reports it.
    pub(super) microcode_revision: Option<u64>,
}

/// Error of a CPU profile that is not usable on a host.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum ProfileMismatch {
    /// The profile is for processors of aarch64.
    #[error("the CPU profile is for aarch64, and the host's processor is x86-64")]
    OtherArchitecture,
    /// The profile is for processors of a different vendor.
    #[error("the CPU profile is for processors of another vendor than the host's")]
    OtherVendor,
    /// The host lacks features of the profile.
    #[error("the host's processor or KVM lacks CPU features of the profile: {0}")]
    Lacks(FeatureSet),
    /// The physical addresses of the host are shorter than those of the profile.
    #[error(
        "the CPU profile has physical addresses of {profile} bits, and the host's processor of \
         {host}"
    )]
    ShorterAddresses {
        /// The address size of the profile in bits.
        profile: u32,
        /// The address size of the host in bits.
        host: u32,
    },
}

impl HostProcessor {
    /// Reads the features of this host.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor cannot return them.
    pub fn read(hypervisor: &dyn Hypervisor) -> Result<Self, HypervisorError> {
        Ok(Self {
            cpuid: hypervisor.supported_cpuid()?,
            arch_capabilities: hypervisor.arch_capabilities()?,
            microcode_revision: hypervisor.microcode_revision()?,
        })
    }

    /// Returns whether guests of this host can run VMs themselves.
    #[must_use]
    pub fn offers_nested_virtualization(&self) -> bool {
        features::has_virtualization(&CpuidTable::new(&self.cpuid))
    }

    /// Returns the features of a guest without a profile, with nested virtualization.
    pub(super) fn features(&self) -> FeatureSet {
        let mut table = CpuidTable::new(&self.cpuid);
        let optional_features = OptionalFeatures {
            performance_counters: Visibility::Hidden,
            nested_virtualization: Visibility::Visible,
            hyper_v: Visibility::Hidden,
        };
        features::describe(&mut table, optional_features, None);
        feature_words::detect(&table, Some(self.arch_capabilities)).features
    }

    /// Returns the size of physical addresses in bits.
    #[must_use]
    pub fn address_bits(&self) -> u32 {
        address_bits(&CpuidTable::new(&self.cpuid))
    }

    /// Returns the profile of this host, and the features that the profile omits because Kiln has
    /// no name for them.
    #[must_use]
    pub fn profile(&self) -> (CpuProfile, FeatureSet) {
        let table = CpuidTable::new(&self.cpuid);
        let features = self.features();
        let profile = CpuProfile {
            signature: table.answer(FEATURES, None).map(|leaf| signature(leaf.eax)),
            address_bits: Some(address_bits(&table)),
            ..CpuProfile::of_host(table.vendor(), &features)
        };
        (profile, features.unnamed())
    }

    /// Returns this processor, restricted to the features of a profile.
    ///
    /// # Errors
    ///
    /// Fails if the host does not support the whole profile.
    pub fn limited_to(&self, profile: &CpuProfile) -> Result<Self, ProfileMismatch> {
        if profile.architecture != CpuArchitecture::X86_64 {
            return Err(ProfileMismatch::OtherArchitecture);
        }
        let mut table = CpuidTable::new(&self.cpuid);
        let vendor = table.vendor();
        if profile.vendor.is_some_and(|wanted| wanted != vendor) {
            return Err(ProfileMismatch::OtherVendor);
        }
        let offered = self.features();
        let chosen = profile.choose(vendor, &offered);
        let chosen = chosen.map_err(ProfileMismatch::Lacks)?;
        let host = address_bits(&table);
        if let Some(profile) = profile.address_bits.filter(|bits| *bits > host) {
            return Err(ProfileMismatch::ShorterAddresses { profile, host });
        }

        let mut arch_capabilities = self.arch_capabilities;
        let (removed, added) = (offered.without(&chosen), chosen.without(&offered));
        feature_words::change(&mut table, &mut arch_capabilities, &removed, &added);
        for (function, feature) in DETAILS {
            if !chosen.contains(&FeatureSet::named([feature])) {
                table.remove(function);
            }
        }
        extended_state::shrink(&mut table);
        let model = |table: &CpuidTable| table.answer(FEATURES, None).map(|leaf| leaf.eax);
        let model_of_host = model(&table);
        if let Some(signature) = profile.signature {
            set_signature(&mut table, signature);
        }
        // The revisions of different processor models are not comparable.
        let has_same_model = model(&table) == model_of_host;
        if let Some(bits) = profile.address_bits {
            set_address_bits(&mut table, bits);
        }
        Ok(Self {
            cpuid: table.into_leaves(),
            arch_capabilities,
            microcode_revision: self.microcode_revision.filter(|_| has_same_model),
        })
    }
}

/// Returns the size of physical addresses in bits.
pub(super) fn address_bits(table: &CpuidTable) -> u32 {
    let sizes = table.answer(ADDRESS_SIZES, None);
    sizes.map_or(0, |leaf| leaf.eax & 0xff)
}

/// Reduces the size of physical addresses.
fn set_address_bits(table: &mut CpuidTable, bits: u32) {
    table.change(ADDRESS_SIZES, |leaf| {
        put(&mut leaf.eax, 0..=7, bits);
        // The size for nested guests. Zero means that it does not differ.
        let nested = leaf.eax >> 16 & 0xff;
        put(&mut leaf.eax, 16..=23, nested.min(bits));
    });
}

/// Decodes the processor signature: family, model and stepping.
fn signature(answer: u32) -> CpuSignature {
    let field = |start: u32, width: u32| answer >> start & ((1 << width) - 1);
    let base_family = field(8, 4);
    let family = if base_family == 0xf {
        base_family + field(20, 8)
    } else {
        base_family
    };
    CpuSignature {
        family,
        model: field(16, 4) << 4 | field(4, 4),
        stepping: field(0, 4),
    }
}

/// Sets the processor signature.
fn set_signature(table: &mut CpuidTable, signature: CpuSignature) {
    let CpuSignature {
        family,
        model,
        stepping,
    } = signature;
    for function in [FEATURES, AMD_FEATURES] {
        table.change(function, |leaf| {
            // AMD's leaf contains zero on Intel processors.
            if leaf.eax != 0 {
                put(&mut leaf.eax, 0..=3, stepping);
                put(&mut leaf.eax, 4..=7, model & 0xf);
                put(&mut leaf.eax, 8..=11, family.min(0xf));
                put(&mut leaf.eax, 16..=19, model >> 4);
                put(&mut leaf.eax, 20..=27, family.saturating_sub(0xf));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a processor with this signature.
    fn processor(answer: u32) -> CpuidTable {
        CpuidTable::new(&[CpuidLeaf {
            function: FEATURES,
            index: None,
            eax: answer,
            ebx: 0,
            ecx: 0,
            edx: 0,
        }])
    }

    #[test]
    fn a_signature_is_read_and_written() {
        // Xeon Platinum 8488C and EPYC 9R14.
        for (answer, family, model, stepping) in
            [(0x0008_06f8, 6, 143, 8), (0x00a1_0f11, 25, 17, 1)]
        {
            let expected = CpuSignature {
                family,
                model,
                stepping,
            };
            assert_eq!(signature(answer), expected);
            let mut table = processor(0x0005_0657);
            set_signature(&mut table, expected);
            assert_eq!(table.answer(FEATURES, None).unwrap().eax, answer);
        }
    }
}
