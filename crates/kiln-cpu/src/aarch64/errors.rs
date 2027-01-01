//! The reasons why a guest cannot run on a host.

use kiln_cpu_profile::{ArmFeatureSet, MainId};
use thiserror::Error;

/// Error of a CPU profile that is not usable on a host.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum ProfileMismatch {
    /// The profile is for processors of x86-64.
    #[error("the CPU profile is for x86-64, and the host's processor is aarch64")]
    OtherArchitecture,
    /// The profile is for a different processor model.
    #[error(
        "the CPU profile is for the processor model {profile}, and the host's processor is {host}"
    )]
    OtherModel {
        /// The model of the profile.
        profile: MainId,
        /// The model of the host.
        host: MainId,
    },
    /// The host lacks features of the profile.
    #[error("the host's processor or KVM lacks CPU features of the profile: {0}")]
    Lacks(ArmFeatureSet),
    /// The host has features that are not in the profile, and that the hypervisor cannot hide.
    #[error("the hypervisor of this host cannot hide CPU features that the profile excludes: {0}")]
    NotHidden(ArmFeatureSet),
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
    /// The profile has shorter physical addresses, and the hypervisor cannot limit those of the
    /// guest.
    #[error(
        "the hypervisor of this host cannot limit physical addresses from {host} to {profile} bits"
    )]
    AddressesNotLimited {
        /// The address size of the profile in bits.
        profile: u32,
        /// The address size of the host in bits.
        host: u32,
    },
}

/// Error of a guest that cannot continue on a host.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum UnfitProcessor {
    /// The processor models differ. Kernels enable workarounds for the errata of a model at boot.
    #[error("the guest has run on the processor model {guest}, and the host's processor is {host}")]
    OtherModel {
        /// The model that the guest has detected.
        guest: MainId,
        /// The model of the host.
        host: MainId,
    },
    /// The host lacks features that the guest may use.
    #[error("the host's processor or KVM lacks CPU features that the guest knows of: {0}")]
    Lacks(ArmFeatureSet),
    /// The physical addresses of the host are shorter, and the guest may use addresses beyond them.
    #[error("the guest has physical addresses of {guest} bits, and the host's processor of {host}")]
    ShorterAddresses {
        /// The address size of the guest in bits.
        guest: u32,
        /// The address size of the host in bits.
        host: u32,
    },
}
