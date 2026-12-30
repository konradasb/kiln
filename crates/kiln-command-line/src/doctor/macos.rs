//! The checks of a Mac.

use kiln_error_codes::ErrorCode;
use kiln_hypervisor::HypervisorError;
use kiln_user_network::{INSTALLATION, Installation};

use super::finding::Finding;
use super::image_files;

/// Checks the host.
pub(super) fn findings() -> Vec<Finding> {
    // Only the creation of a VM shows whether the program has the entitlement.
    let vm = kiln_vmm::open_hypervisor().and_then(|hypervisor| hypervisor.create_vm().map(drop));
    vec![
        hypervisor(vm),
        userspace_network(Installation::of_this_host()),
        image_files::check(),
    ]
}

/// Returns the finding for the outcome of the creation of a VM.
fn hypervisor(result: Result<(), HypervisorError>) -> Finding {
    /// The part of the host.
    const SUBJECT: &str = "hypervisor";
    match result {
        Ok(()) => Finding::good(SUBJECT, "Hypervisor.framework can create a VM"),
        Err(error) => Finding::failed(
            SUBJECT,
            ErrorCode::NoKvm,
            error.to_string(),
            "use a Mac with Apple silicon and macOS 26 or newer, and a program with the \
             entitlement com.apple.security.hypervisor",
        ),
    }
}

/// Returns the finding for the program that provides userspace networks.
fn userspace_network(installation: Installation) -> Finding {
    /// The part of the host.
    const SUBJECT: &str = "gvproxy";
    match installation {
        Installation::Recent => Finding::good(SUBJECT, "installed, for the networks of guests"),
        Installation::Outdated => Finding::limited(
            SUBJECT,
            "older than version 0.9.0, so guests have no networks",
            INSTALLATION,
        ),
        Installation::Missing => Finding::limited(
            SUBJECT,
            "not installed, so guests have no networks",
            INSTALLATION,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::super::failure;
    use super::super::finding::Verdict;
    use super::*;

    #[test]
    fn a_mac_without_the_hypervisor_cannot_run_vms() {
        let error = HypervisorError::MissingCapability {
            capability: "virtual machines",
        };
        let finding = hypervisor(Err(error));
        assert_eq!(failure(&[finding]).unwrap().code, ErrorCode::NoKvm);
        assert!(failure(&[hypervisor(Ok(()))]).is_none());
    }

    #[test]
    fn a_mac_without_a_recent_gvproxy_can_run_vms() {
        for (installation, verdict) in [
            (Installation::Recent, Verdict::Good),
            (Installation::Outdated, Verdict::Limited),
            (Installation::Missing, Verdict::Limited),
        ] {
            assert_eq!(userspace_network(installation).verdict, verdict);
        }
    }
}
