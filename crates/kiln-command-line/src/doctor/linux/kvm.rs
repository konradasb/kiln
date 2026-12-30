//! The check of KVM, which every VM requires.
//!
//! It creates an empty VM: access to `/dev/kvm` is not enough on an aarch64 processor without a
//! `GICv3`, or while another hypervisor uses the processor.

use std::io;

use kiln_error_codes::ErrorCode;
use kiln_hypervisor::HypervisorError;

use super::host_files::is_refused_to_container;
use crate::doctor::finding::Finding;

/// The fix for a host without KVM.
const TURN_ON: &str = if cfg!(target_arch = "aarch64") {
    "use a host whose kernel starts in EL2, or turn on nested virtualization for this VM"
} else {
    "sudo modprobe kvm_intel (or kvm_amd), and turn on virtualization in the firmware"
};

/// Tests KVM.
pub(super) fn check() -> Finding {
    let vm = kiln_vmm::open_hypervisor().and_then(|hypervisor| hypervisor.create_vm());
    finding(vm.map(drop))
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
            io::ErrorKind::PermissionDenied if is_refused_to_container(source) => (
                ErrorCode::KvmNotAllowed,
                "add the device to the container, such as with --device /dev/kvm",
            ),
            io::ErrorKind::PermissionDenied => (
                ErrorCode::KvmNotAllowed,
                "sudo usermod -aG kvm $USER, and log in again",
            ),
            _ => (ErrorCode::NoKvm, TURN_ON),
        },
        HypervisorError::PageSize { .. } => {
            (ErrorCode::HostPageSize, "boot a kernel with pages of 4 KiB")
        }
        HypervisorError::Refused { source, .. } => match source.kind() {
            io::ErrorKind::ResourceBusy => (
                ErrorCode::HostExhausted,
                "stop the other hypervisor on this host, such as VirtualBox",
            ),
            _ => (
                ErrorCode::HostExhausted,
                "free some memory, or raise the limit on open files",
            ),
        },
        _ => (
            ErrorCode::KvmTooOld,
            "run a newer kernel. An aarch64 processor also needs a GICv3",
        ),
    };
    Finding::failed(SUBJECT, code, error.to_string(), fix)
}
