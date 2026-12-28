//! CPU profiles: allowlists of the CPU features of a guest.
//!
//! A guest reads the features of its processor once, at boot. If the guest gets all features of its
//! host, it can move only to hosts with the same features. A [`CpuProfile`] limits the guest to the
//! common features of a fleet.
//!
//! A profile lists the visible features and not the hidden ones. Features of later processors
//! therefore stay hidden until the profile is extended.
//!
//! The module `aarch64` contains the features of aarch64. All other modules with features are for
//! x86-64.
//!
//! This crate handles only names and sets. It does not query a processor, and runs on every
//! platform.
#![forbid(unsafe_code)]

mod aarch64;
mod architecture;
mod common_profile;
mod dependencies;
mod detected_processor;
mod feature_set;
mod feature_table;
mod feature_word;
mod level;
mod profile;

pub use aarch64::{
    ArmFeatureSet, ArmIdRegister, DetectedArmProcessor, MainId, UnnamedFeatures, arm_address_bits,
    limit_arm_addresses,
};
pub use architecture::CpuArchitecture;
pub use common_profile::NoCommonProfile;
pub use detected_processor::{CpuidAnswer, DetectedProcessor, HYPERVISOR_LEAF_DISTANCE};
pub use feature_set::FeatureSet;
pub use feature_table::ALIASES;
pub use feature_word::{FeatureWord, Half, Place, Register};
pub use level::CpuLevel;
pub use profile::{CpuProfile, CpuSignature, CpuVendor, ProfileError};

#[cfg(test)]
mod tests;
