//! The CPU features of aarch64, and the profiles that consist of them.
//!
//! An aarch64 processor describes itself in the registers `ID_AA64*_EL1`. They consist of 4-bit
//! fields. A field contains the version of an extension: a higher number includes all features of
//! the lower ones.
//!
//! The features of this module are those that KVM can hide from a guest. All others, such as
//! pointer authentication, follow from the processor model, which must be the same on all hosts of
//! a guest.

mod address_size;
mod detected_processor;
mod feature_set;
mod feature_table;
mod id_register;
mod main_id;
mod profile;

pub use address_size::{arm_address_bits, limit_arm_addresses};
pub use detected_processor::DetectedArmProcessor;
pub use feature_set::{ArmFeatureSet, UnnamedFeatures};
pub use id_register::ArmIdRegister;
pub use main_id::MainId;

#[cfg(test)]
mod tests;
