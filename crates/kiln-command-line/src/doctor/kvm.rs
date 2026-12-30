//! The check of KVM, which every VM requires.

use std::io;

use kiln_error_codes::ErrorCode;
use kiln_hypervisor::HypervisorError;

use super::finding::Finding;

/// Tests KVM.
pub(super) fn check() -> Finding {
    finding(kiln_vmm::open_hypervisor().map(drop))
}

/// Returns the finding for the outcome of the test.
pub(super) fn finding(result: Result<(), HypervisorError>) -> Finding {
    /// The part of the host.
    const SUBJECT: &str = "KVM";
    let error = match result {
        Ok(()) => return Finding::good(SUBJECT, "/dev/kvm works, and has all that Kiln needs"),
        Err(error) => error,
    };
    let (code, fix) = match &error {
        HypervisorError::Open { source, .. } => match source.kind() {
            io::ErrorKind::PermissionDenied => (
                ErrorCode::KvmNotAllowed,
                "sudo usermod -aG kvm $USER, and log in again",
            ),
            _ => (
                ErrorCode::NoKvm,
                "sudo modprobe kvm_intel (or kvm_amd), and turn on virtualization in the firmware",
            ),
        },
        HypervisorError::PageSize { .. } => {
            (ErrorCode::HostPageSize, "boot a kernel with pages of 4 KiB")
        }
        _ => (ErrorCode::KvmTooOld, "run a newer kernel"),
    };
    Finding::failed(SUBJECT, code, error.to_string(), fix)
}
