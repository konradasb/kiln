//! The check of the operations on guest memory that only recent kernels have.

use kiln_memory::{PageUse, WithheldMemory};

use super::finding::Finding;

/// Tests the operations. Returns nothing if this user may not use `userfaultfd`, which another
/// check reports.
pub(super) fn check() -> Option<Finding> {
    Some(finding(
        PageUse::is_supported()?,
        WithheldMemory::is_supported()?,
    ))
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
