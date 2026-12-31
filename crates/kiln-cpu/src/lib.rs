//! Features and feature registers of vCPUs.
//!
//! KVM returns the features that the host's processor supports for guests. A guest that moves
//! between hosts may use only their common features. [`HostProcessor::limited_to`] applies such a
//! profile (`kiln-cpu-profile`).
//!
//! - On x86-64, the VMM writes the whole description of the processor: the CPUID leaves and the
//!   model-specific registers.
//! - On aarch64, KVM creates the description, and the VMM can only limit it.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]

#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(target_arch = "x86_64")]
mod x86_64;

#[cfg(target_arch = "aarch64")]
pub use aarch64::{
    HostProcessor, LimitedProcessor, ProcessorDescription, ProcessorFeatures, ProfileMismatch,
    UnfitProcessor, UnnamedFields, offers_scalable_vectors,
};
#[cfg(target_arch = "x86_64")]
pub use x86_64::{
    CpuSettings, HostCpuid, HostProcessor, OptionalFeatures, ProcessorDescription, ProfileMismatch,
    UnfitProcessor, Visibility, adapt_saved_state, check, describe, guest_cpuid, prepare,
};
