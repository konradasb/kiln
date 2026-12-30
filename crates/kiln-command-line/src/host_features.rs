//! The features that are available to this process on this host.
//!
//! This check runs at every start of a VM, so it uses only fast queries. `kiln doctor` tests the
//! features.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

use kiln_api::Feature;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

/// Returns the available features. The list is empty if the host cannot run VMs.
pub(crate) fn of_this_process() -> Vec<Feature> {
    let Ok(hypervisor) = kiln_vmm::open_hypervisor() else {
        return Vec::new();
    };
    let features = Feature::ALL.iter().copied();
    features
        .filter(|feature| system::is_there(*feature, &*hypervisor))
        .collect()
}
