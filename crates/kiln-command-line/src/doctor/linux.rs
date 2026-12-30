//! The checks of a Linux host.

mod disk_requests;
mod guest_memory;
mod host_files;
mod isolation;
mod kvm;
mod path_rules;
mod userspace_network;

use super::finding::Finding;
use super::image_files;
use host_files::HostFiles;

/// Checks the host.
pub(super) fn findings() -> Vec<Finding> {
    let mut findings = vec![
        kvm::check(),
        disk_requests::check(),
        path_rules::check(),
        userspace_network::check(),
        image_files::check(),
    ];
    findings.extend(guest_memory::check());
    findings.extend(HostFiles::of_this_host().check());
    findings
}

#[cfg(test)]
mod tests;
