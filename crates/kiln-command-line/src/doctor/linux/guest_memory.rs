//! The checks of the operations on guest memory that only recent kernels have, and of the
//! permission for them.

use std::path::Path;

use kiln_memory::{PageUse, WithheldMemory};

use super::host_files::{permanent_access, permanent_setting};
use crate::doctor::finding::Finding;

/// The device that permits its users to handle the page faults of a guest. Kernels before Linux 6.1
/// lack it, and most containers do too.
const DEVICE: &str = "/dev/userfaultfd";

/// Tests the permission and the operations. The findings lack the operations if this user may not
/// use `userfaultfd` at all.
pub(super) fn check() -> Vec<Finding> {
    let is_permitted = WithheldMemory::is_permitted();
    let mut findings = vec![access_finding(is_permitted, Path::new(DEVICE).exists())];
    let support = PageUse::is_supported().zip(WithheldMemory::is_supported());
    findings.extend(support.map(|(reports, provides)| finding(reports, provides)));
    findings
}

/// Returns the finding for a process that may or may not handle the page faults of a guest, on a
/// host with or without the device.
pub(super) fn access_finding(is_permitted: bool, has_device: bool) -> Finding {
    /// The part of the host.
    const SUBJECT: &str = "userfaultfd";
    if is_permitted {
        return Finding::good(
            SUBJECT,
            "guests can run before all of their memory is loaded",
        );
    }
    let (fix, permanent_fix) = if has_device {
        (
            "sudo setfacl -m u:$USER:rw /dev/userfaultfd",
            permanent_access(DEVICE),
        )
    } else {
        (
            "sudo sysctl vm.unprivileged_userfaultfd=1, or add /dev/userfaultfd to the container",
            permanent_setting("vm.unprivileged_userfaultfd=1"),
        )
    };
    Finding::limited(
        SUBJECT,
        "this user cannot restore fragmented snapshots, or from a memory server, on demand",
        fix,
    )
    .with_permanent_fix(permanent_fix)
}

/// Returns the finding for a kernel that can or cannot report the memory that a guest uses, and
/// that can or cannot provide memory from a server.
pub(super) fn finding(reports_use: bool, provides_memory: bool) -> Finding {
    /// The part of the host.
    const SUBJECT: &str = "guest memory";
    /// The fix.
    const UPDATE: &str = "run Linux 6.8 or newer";
    let missing = match (reports_use, provides_memory) {
        (true, true) => {
            return Finding::good(
                SUBJECT,
                "working sets can be recorded, and VMs can use memory servers",
            );
        }
        (true, false) => "VMs cannot use memory servers",
        (false, true) => "the working set of a VM cannot be recorded",
        (false, false) => {
            "the working set of a VM cannot be recorded, and VMs cannot use memory servers"
        }
    };
    Finding::limited(SUBJECT, format!("the kernel is too old: {missing}"), UPDATE)
}
