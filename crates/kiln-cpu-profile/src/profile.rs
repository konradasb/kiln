//! The specification of the guest's processor.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::dependencies::{
    first_unmet, state_components, unused_state_components, with_dependents,
};
use crate::feature_word::{Place, Register, cpuid};
use crate::{ArmFeatureSet, CpuArchitecture, CpuLevel, FeatureSet, MainId};

/// The minimum and maximum width of physical addresses, in bits.
const ADDRESS_BITS: std::ops::RangeInclusive<u32> = 36..=52;

/// The CPU that the guest sees, so that the guest can move between hosts with different processors.
/// With `level` or `features`, the guest gets exactly these features. Without either, it gets the
/// features of the host.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CpuProfile {
    /// The architecture of the hosts. The default is x86-64.
    #[serde(skip_serializing_if = "CpuArchitecture::is_default")]
    pub architecture: CpuArchitecture,
    /// The microarchitecture level of x86-64, together with the mitigations that the host offers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<CpuLevel>,
    /// Additional features, by their names in Linux, such as `aes`. The host must support all of
    /// them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// Features to hide from the guest, together with all features that depend on them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub without: Vec<String>,
    /// The required vendor of the host's processor, for x86-64. The default is any vendor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<CpuVendor>,
    /// The processor model that the guest sees, for x86-64. The default is that of the host.
    /// Kernels choose mitigations by the model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<CpuSignature>,
    /// The required model of the host's processor, for aarch64: the value of `MIDR_EL1` in
    /// hexadecimal notation, such as `0x413fd0c1`. The default is any model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midr: Option<MainId>,
    /// The width of physical addresses in bits. The default is that of the host.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 36, max = 52))]
    pub address_bits: Option<u32>,
}

/// A processor vendor.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CpuVendor {
    /// Intel, and vendors whose processors use the same feature flags.
    Intel,
    /// AMD, and Hygon, whose processors are based on AMD's.
    Amd,
}

/// A processor model, in the numbers that `lscpu` shows.
#[derive(
    Clone, Copy, Debug, Deserialize, Eq, JsonSchema, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(deny_unknown_fields)]
pub struct CpuSignature {
    /// The family.
    #[schemars(range(min = 6, max = 270))]
    pub family: u32,
    /// The model within the family.
    #[schemars(range(max = 255))]
    pub model: u32,
    /// The revision of the model.
    #[schemars(range(max = 15))]
    pub stepping: u32,
}

/// An error in a profile, with the field that causes it.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum ProfileError {
    /// The feature name is unknown.
    #[error("unknown CPU feature `{name}`")]
    UnknownFeature {
        /// The field that contains the name.
        field: &'static str,
        /// The position in the list.
        position: usize,
        /// The name.
        name: String,
    },
    /// The feature belongs to the other architecture.
    #[error("`{name}` is a CPU feature of {}, and the profile is for {architecture}", .architecture.other())]
    FeatureOfOtherArchitecture {
        /// The field that contains the name.
        field: &'static str,
        /// The position in the list.
        position: usize,
        /// The name.
        name: String,
        /// The architecture of the profile.
        architecture: CpuArchitecture,
    },
    /// The field belongs to the other architecture.
    #[error("not available in a CPU profile for {architecture}")]
    FieldOfOtherArchitecture {
        /// The field.
        field: &'static str,
        /// The architecture of the profile.
        architecture: CpuArchitecture,
    },
    /// A feature requires another one that the guest does not have.
    #[error("the CPU feature `{feature}` requires `{needed}`")]
    Unmet {
        /// The feature.
        feature: &'static str,
        /// The required feature.
        needed: &'static str,
    },
    /// A guest without knowledge of the vulnerability would be unprotected.
    #[error("`{name}` cannot be hidden: it reports a vulnerability to the guest")]
    HidesVulnerability {
        /// The position in `without`.
        position: usize,
        /// The name of the feature.
        name: String,
    },
    /// The number is outside the valid range.
    #[error("must be from {least} to {most}")]
    OutOfRange {
        /// The path of the field in the profile.
        field: &'static [&'static str],
        /// The minimum.
        least: u32,
        /// The maximum.
        most: u32,
    },
}

impl CpuProfile {
    /// Validates the profile independently of a host.
    ///
    /// # Errors
    ///
    /// Fails with the first error.
    pub fn check(&self) -> Result<(), ProfileError> {
        self.check_fields()?;
        self.check_names()?;
        match self.architecture {
            CpuArchitecture::X86_64 => self.check_dependencies()?,
            CpuArchitecture::Aarch64 => {
                let required = self.required_on_arm();
                if let Some((feature, needed)) = required.and_then(ArmFeatureSet::first_unmet) {
                    return Err(ProfileError::Unmet { feature, needed });
                }
            }
        }
        self.check_numbers()
    }

    /// Checks that the profile has only fields of its architecture.
    fn check_fields(&self) -> Result<(), ProfileError> {
        let fields = match self.architecture {
            CpuArchitecture::X86_64 => vec![("midr", self.midr.is_some())],
            CpuArchitecture::Aarch64 => vec![
                ("level", self.level.is_some()),
                ("vendor", self.vendor.is_some()),
                ("signature", self.signature.is_some()),
            ],
        };
        match fields.into_iter().find(|(_, is_present)| *is_present) {
            Some((field, _)) => Err(ProfileError::FieldOfOtherArchitecture {
                field,
                architecture: self.architecture,
            }),
            None => Ok(()),
        }
    }

    /// Checks that the architecture has all features with these names.
    fn check_names(&self) -> Result<(), ProfileError> {
        let architecture = self.architecture;
        for (field, names) in [("features", &self.features), ("without", &self.without)] {
            let mut names = names.iter().enumerate();
            let unknown = names.find(|(_, name)| !architecture.has_feature(name));
            let Some((position, name)) = unknown else {
                continue;
            };
            let name = name.clone();
            return Err(if architecture.other().has_feature(&name) {
                ProfileError::FeatureOfOtherArchitecture {
                    field,
                    position,
                    name,
                    architecture,
                }
            } else {
                ProfileError::UnknownFeature {
                    field,
                    position,
                    name,
                }
            });
        }
        Ok(())
    }

    /// Checks the dependencies between x86-64 features.
    fn check_dependencies(&self) -> Result<(), ProfileError> {
        let vulnerabilities = FeatureSet::vulnerabilities();
        let is_affected = |name: &String| vulnerabilities.names().any(|one| one == name);
        if let Some(position) = self.without.iter().position(is_affected) {
            return Err(ProfileError::HidesVulnerability {
                position,
                name: self.without[position].clone(),
            });
        }
        if let Some(required) = self.required()
            && let Some((feature, needed)) = first_unmet(&required)
        {
            return Err(ProfileError::Unmet { feature, needed });
        }
        Ok(())
    }

    /// Validates the numbers.
    fn check_numbers(&self) -> Result<(), ProfileError> {
        let check = |field, number: Option<u32>, least, most| match number {
            Some(number) if !(least..=most).contains(&number) => {
                Err(ProfileError::OutOfRange { field, least, most })
            }
            _ => Ok(()),
        };
        let signature = self.signature;
        // Models before family 6 have only 4 bits. The family is the sum of a 4-bit and an 8-bit
        // field.
        check(
            &["signature", "family"],
            signature.map(|it| it.family),
            6,
            270,
        )?;
        check(
            &["signature", "model"],
            signature.map(|it| it.model),
            0,
            255,
        )?;
        check(
            &["signature", "stepping"],
            signature.map(|it| it.stepping),
            0,
            15,
        )?;
        let (least, most) = (*ADDRESS_BITS.start(), *ADDRESS_BITS.end());
        check(&["address_bits"], self.address_bits, least, most)
    }

    /// Returns whether the guest gets only the listed features, and not all features of the host.
    #[must_use]
    pub fn is_exact(&self) -> bool {
        self.level.is_some() || !self.features.is_empty()
    }

    /// Returns the features that a host must have, if the profile lists any.
    fn required(&self) -> Option<FeatureSet> {
        let level = self.level.map_or_default(CpuLevel::required);
        self.is_exact()
            .then(|| (self.listed() | level).without(&self.hidden()))
    }

    /// Returns the features that are always hidden from the guest.
    fn hidden(&self) -> FeatureSet {
        with_dependents(FeatureSet::named(self.without.iter().map(String::as_str)))
    }

    /// Returns the guest features on an x86-64 host with these features.
    ///
    /// # Errors
    ///
    /// Fails with the missing features of the host.
    pub fn choose(
        &self,
        vendor: CpuVendor,
        offered: &FeatureSet,
    ) -> Result<FeatureSet, FeatureSet> {
        let hidden = self.hidden();
        let Some(required) = self.required() else {
            let chosen = offered.without(&hidden);
            let unused = unused_state_components(&chosen);
            return Ok(chosen.without(&state_set(unused)));
        };
        let affected = FeatureSet::vulnerabilities();
        let missing = required.without(&affected).without(offered);
        if !missing.is_empty() {
            return Err(missing);
        }
        let mut wanted = required | affected;
        if let Some(level) = self.level {
            // The absence of a vulnerability depends on the host. A restore on a vulnerable host
            // fails.
            let immunities = offered.only(|place| matches!(place, Place::Capabilities(_)));
            let immunities = immunities.without(&immunities.unnamed());
            wanted = wanted | level.optional(vendor) | immunities;
        }
        let chosen = *offered & wanted.without(&hidden);
        let state = *offered & state_set(state_components(&chosen));
        // The guest may be reported as vulnerable on a host that is not.
        Ok(chosen | state | required & affected)
    }
}

/// Returns a set with these components of the extended state.
fn state_set(components: u32) -> FeatureSet {
    let state = cpuid(0xd, Some(0), Register::Eax);
    FeatureSet::read(|place| if *place == state { components } else { 0 })
}
