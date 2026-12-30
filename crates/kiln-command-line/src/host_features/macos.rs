//! The features of a Mac. The list of what the host lacks matches that of `kiln-vmm`, which refuses
//! a VM with such a feature. See decision 0261.

use kiln_api::Feature;
use kiln_hypervisor::Hypervisor;

/// Returns whether the feature is available to a VM of this process.
pub(super) fn is_there(feature: Feature, _hypervisor: &dyn Hypervisor) -> bool {
    !matches!(
        feature,
        Feature::DiskDirectIo
            | Feature::DiskServer
            | Feature::TapNetwork
            | Feature::AutomaticNetwork
            | Feature::PassedNetwork
            | Feature::UserNetwork
            | Feature::NetworkQueues
            | Feature::NetworkVhost
            | Feature::NetworkReach
            | Feature::NetworkReachNames
            | Feature::Metadata
            | Feature::SharedDirectory
            | Feature::ShareExtendedAttributes
            | Feature::ShareHotplug
            | Feature::VhostUser
            | Feature::VhostUserHotplug
            | Feature::HostDevice
            | Feature::CpuProfile
            | Feature::NestedVirtualization
            | Feature::HyperV
            | Feature::HugePages
            | Feature::Snapshot
            | Feature::IncrementalSnapshot
            | Feature::SnapshotDisks
            | Feature::SnapshotDiskServer
            | Feature::SnapshotStream
            | Feature::PanicSnapshot
            | Feature::Debugger
            | Feature::WorkingSet
            | Feature::MemoryServer
            | Feature::Fork
            | Feature::PathRules
            | Feature::Jail
    )
}
