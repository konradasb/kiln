//! The features that are available to this process on this host.
//!
//! This check runs at every start of a VM, so it uses only fast queries. `kiln doctor` tests the
//! features.

use kiln_api::Feature;
use kiln_confinement::{PathRulesSupport, path_rules_support};
#[cfg(target_arch = "x86_64")]
use kiln_cpu::HostProcessor;
use kiln_hypervisor::Hypervisor;
use rustix::fs::{Access, access};
use rustix::process::geteuid;
use rustix::thread::{CapabilitySet, capabilities};

/// Returns the available features. The list is empty if the host cannot run VMs.
pub(crate) fn of_this_process() -> Vec<Feature> {
    let Ok(hypervisor) = kiln_vmm::open_hypervisor() else {
        return Vec::new();
    };
    let features = Feature::ALL.iter().copied();
    features
        .filter(|feature| is_there(*feature, &*hypervisor))
        .collect()
}

/// Returns whether the feature is available to a VM of this process.
fn is_there(feature: Feature, hypervisor: &dyn Hypervisor) -> bool {
    match feature {
        Feature::TapNetwork => can_use_taps(),
        Feature::AutomaticNetwork => can_use_taps() && may_change_networks(),
        Feature::NetworkVhost => can_use_taps() && can_use("/dev/vhost-net"),
        Feature::UserNetwork => kiln_user_network::is_installed(),
        Feature::NestedVirtualization => offers_nested_virtualization(hypervisor),
        Feature::HyperV => offers_hyper_v(hypervisor),
        Feature::PathRules => path_rules_support() != PathRulesSupport::Missing,
        Feature::Jail => geteuid().is_root(),
        // These features require only the hypervisor.
        _ => true,
    }
}

/// Returns whether the hypervisor lets guests run VMs themselves.
#[cfg(target_arch = "x86_64")]
fn offers_nested_virtualization(hypervisor: &dyn Hypervisor) -> bool {
    HostProcessor::read(hypervisor).is_ok_and(|host| host.offers_nested_virtualization())
}

/// Returns whether the hypervisor lets guests run VMs themselves. Kiln does not support this on
/// aarch64.
#[cfg(target_arch = "aarch64")]
fn offers_nested_virtualization(_hypervisor: &dyn Hypervisor) -> bool {
    false
}

/// Returns whether the hypervisor implements the Hyper-V interface.
#[cfg(target_arch = "x86_64")]
fn offers_hyper_v(hypervisor: &dyn Hypervisor) -> bool {
    hypervisor.offers_hyper_v()
}

/// Returns whether the hypervisor implements the Hyper-V interface, which exists only on x86-64.
#[cfg(target_arch = "aarch64")]
fn offers_hyper_v(_hypervisor: &dyn Hypervisor) -> bool {
    false
}

/// Returns whether this process can use tap devices.
fn can_use_taps() -> bool {
    can_use("/dev/net/tun")
}

/// Returns whether this process can open a device file for reading and writing.
fn can_use(path: &str) -> bool {
    access(path, Access::READ_OK | Access::WRITE_OK).is_ok()
}

/// Returns whether this process may create networks.
fn may_change_networks() -> bool {
    let needed = CapabilitySet::NET_ADMIN | CapabilitySet::SYS_ADMIN;
    capabilities(None).is_ok_and(|sets| sets.effective.contains(needed))
}
