//! Profiles of aarch64 processors.

use super::{ArmFeatureSet, MainId, UnnamedFeatures};
use crate::{CpuArchitecture, CpuProfile, NoCommonProfile};

impl CpuProfile {
    /// Returns the profile of an aarch64 host with these features.
    #[must_use]
    pub fn of_arm_host(processor: MainId, address_bits: u32, offered: ArmFeatureSet) -> Self {
        Self {
            architecture: CpuArchitecture::Aarch64,
            features: offered.names().map(str::to_owned).collect(),
            midr: Some(processor),
            address_bits: Some(address_bits),
            ..Self::default()
        }
    }

    /// Returns the guest features on an aarch64 host with these features.
    ///
    /// # Errors
    ///
    /// Fails with the missing features of the host.
    pub fn choose_on_arm(&self, offered: ArmFeatureSet) -> Result<ArmFeatureSet, ArmFeatureSet> {
        let Some(required) = self.required_on_arm() else {
            return Ok(offered.without(self.hidden_on_arm()));
        };
        let missing = required.without(offered);
        if missing.is_empty() {
            Ok(required)
        } else {
            Err(missing)
        }
    }

    /// Returns whether the guest gets the features of the host that Kiln has no name for.
    #[must_use]
    pub fn unnamed_features(&self) -> UnnamedFeatures {
        if self.is_exact() {
            UnnamedFeatures::Hidden
        } else {
            UnnamedFeatures::Visible
        }
    }

    /// Returns the features that an aarch64 host must have, if the profile lists any.
    pub(crate) fn required_on_arm(&self) -> Option<ArmFeatureSet> {
        self.is_exact()
            .then(|| self.listed_on_arm().without(self.hidden_on_arm()))
    }

    /// Returns the features that are always hidden from an aarch64 guest.
    fn hidden_on_arm(&self) -> ArmFeatureSet {
        ArmFeatureSet::named(self.without.iter().map(String::as_str)).with_dependents()
    }

    /// Returns the aarch64 features in the list of the profile.
    fn listed_on_arm(&self) -> ArmFeatureSet {
        ArmFeatureSet::named(self.features.iter().map(String::as_str))
    }

    /// Returns the profile for guests that run on all of these aarch64 hosts. The processors must
    /// be of the same model, because KVM does not let a guest move to another model.
    pub(crate) fn common_on_arm(hosts: &[Self], first: &Self) -> Result<Self, NoCommonProfile> {
        if hosts.iter().any(|host| host.midr != first.midr) {
            return Err(NoCommonProfile::DifferentModels);
        }
        let sets = hosts.iter().map(Self::listed_on_arm);
        let in_all = sets.reduce(ArmFeatureSet::intersection).unwrap_or_default();
        Ok(Self {
            architecture: CpuArchitecture::Aarch64,
            features: in_all.names().map(str::to_owned).collect(),
            midr: first.midr,
            address_bits: hosts.iter().filter_map(|host| host.address_bits).min(),
            ..Self::default()
        })
    }
}
