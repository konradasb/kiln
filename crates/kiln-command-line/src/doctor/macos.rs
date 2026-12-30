//! The checks of a Mac.

use kiln_error_codes::ErrorCode;
use kiln_hypervisor::HypervisorError;

use super::finding::Finding;

/// Checks the host.
pub(super) fn findings() -> Vec<Finding> {
    vec![hypervisor(kiln_vmm::open_hypervisor().and_then(
        // Only the creation of a VM shows whether the program has the entitlement.
        |hypervisor| hypervisor.create_vm().map(drop),
    ))]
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

#[cfg(test)]
mod tests {
    use super::super::failure;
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
}
