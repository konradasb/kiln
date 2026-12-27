//! The common profile of several hosts.

use thiserror::Error;

use crate::dependencies::with_needs_met;
use crate::{CpuArchitecture, CpuProfile, CpuVendor, FeatureSet};

/// The suffix of features that report the absence of a vulnerability.
const IMMUNITY_SUFFIX: &str = "_no";

/// The reason why hosts have no common profile.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum NoCommonProfile {
    /// The list of profiles is empty.
    #[error("the list of profiles is empty")]
    NoProfile,
    /// A profile does not describe a host.
    #[error(
        "profile {} does not describe a host, which has `features` and neither `level` nor \
         `without`",
        .position.saturating_add(1)
    )]
    NotOfHost {
        /// The position of the profile.
        position: usize,
    },
    /// A guest cannot move between processors of different vendors.
    #[error("the hosts have processors of different vendors")]
    DifferentVendors,
    /// A guest cannot move between architectures.
    #[error("the hosts have different architectures")]
    DifferentArchitectures,
    /// An aarch64 guest cannot move between processor models.
    #[error("the hosts have different processor models, between which aarch64 guests cannot move")]
    DifferentModels,
}

impl CpuProfile {
    /// Returns the profile for guests that run on all of these hosts. Each argument is the profile
    /// of a host.
    ///
    /// - Features that a host lacks are excluded.
    /// - The guest is reported as vulnerable if one of the hosts is.
    /// - The guest gets the processor model of the host with the most vulnerabilities, because
    ///   kernels also choose mitigations by the model. Among equals, it is the oldest model.
    ///
    /// # Errors
    ///
    /// Fails if the hosts have different vendors or architectures, or a profile does not describe a
    /// host. Also fails if the hosts have different aarch64 processors.
    pub fn common(hosts: &[Self]) -> Result<Self, NoCommonProfile> {
        let first = hosts.first().ok_or(NoCommonProfile::NoProfile)?;
        for (position, host) in hosts.iter().enumerate() {
            if !host.is_of_host() {
                return Err(NoCommonProfile::NotOfHost { position });
            }
        }
        if hosts
            .iter()
            .any(|host| host.architecture != first.architecture)
        {
            return Err(NoCommonProfile::DifferentArchitectures);
        }
        if first.architecture == CpuArchitecture::Aarch64 {
            return Self::common_on_arm(hosts, first);
        }
        if hosts.iter().any(|host| host.vendor != first.vendor) {
            return Err(NoCommonProfile::DifferentVendors);
        }
        let sets = hosts.iter().map(Self::listed);
        let in_all = sets.clone().reduce(|one, other| one & other);
        let in_any = sets.reduce(|one, other| one | other);
        let affected = FeatureSet::vulnerabilities() & in_any.unwrap_or_default();
        let features = in_all.unwrap_or_default() | affected;
        let most_vulnerable = hosts
            .iter()
            .min_by_key(|host| (host.immunity_count(), host.signature));
        Ok(Self {
            features: features.names().map(str::to_owned).collect(),
            vendor: first.vendor,
            signature: most_vulnerable.and_then(|host| host.signature),
            address_bits: hosts.iter().filter_map(|host| host.address_bits).min(),
            ..Self::default()
        })
    }

    /// Returns the profile of a host with these features. Nested virtualization is excluded,
    /// because Kiln does not compare the registers that describe it.
    #[must_use]
    pub fn of_host(vendor: CpuVendor, offered: &FeatureSet) -> Self {
        let nested = FeatureSet::named(["vmx", "svm"]);
        let features = with_needs_met(offered.without(&nested));
        Self {
            features: features.names().map(str::to_owned).collect(),
            vendor: Some(vendor),
            ..Self::default()
        }
    }

    /// Returns whether this profile describes a host.
    fn is_of_host(&self) -> bool {
        !self.features.is_empty() && self.level.is_none() && self.without.is_empty()
    }

    /// Returns the features in the list of the profile.
    pub(crate) fn listed(&self) -> FeatureSet {
        FeatureSet::named(self.features.iter().map(String::as_str))
    }

    /// Returns the number of vulnerabilities that the processor reports as absent.
    fn immunity_count(&self) -> usize {
        let names = self.features.iter();
        names.filter(|name| name.ends_with(IMMUNITY_SUFFIX)).count()
    }
}
