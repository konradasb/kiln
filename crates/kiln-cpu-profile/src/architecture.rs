//! The processor architectures of profiles.

use std::fmt::{self, Display, Formatter};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ArmFeatureSet, FeatureSet};

/// A processor architecture.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub enum CpuArchitecture {
    /// The 64-bit architecture of Intel and AMD.
    #[default]
    #[serde(rename = "x86-64")]
    X86_64,
    /// The 64-bit architecture of Arm.
    #[serde(rename = "aarch64")]
    Aarch64,
}

impl CpuArchitecture {
    /// Returns whether this is the default architecture of a profile.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes a reference"
    )]
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Returns the other architecture.
    pub(crate) const fn other(self) -> Self {
        match self {
            Self::X86_64 => Self::Aarch64,
            Self::Aarch64 => Self::X86_64,
        }
    }

    /// Returns whether the architecture has a feature with this name.
    pub(crate) fn has_feature(self, name: &str) -> bool {
        self.feature_names().contains(&name)
    }

    /// Returns the names of all features that a profile for this architecture can contain.
    #[must_use]
    pub fn feature_names(self) -> Vec<&'static str> {
        match self {
            Self::X86_64 => FeatureSet::all_names().collect(),
            Self::Aarch64 => ArmFeatureSet::all_names().collect(),
        }
    }
}

impl Display for CpuArchitecture {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::X86_64 => "x86-64",
            Self::Aarch64 => "aarch64",
        })
    }
}
