//! The check of Landlock, which restricts Kiln's access to files.

use kiln_confinement::{PathRulesSupport, path_rules_support};

use crate::doctor::finding::Finding;

/// Tests the support.
pub(super) fn check() -> Finding {
    finding(path_rules_support())
}

/// Returns the finding for the supported scope.
pub(super) fn finding(support: PathRulesSupport) -> Finding {
    /// The part of the host.
    const SUBJECT: &str = "Landlock";
    /// The fix.
    const TURN_ON: &str = "add landlock to the list in /sys/kernel/security/lsm, by the kernel's \
                           parameter lsm=";
    match support {
        PathRulesSupport::Full => Finding::good(SUBJECT, "an escaped guest cannot open files"),
        PathRulesSupport::Partial => Finding::limited(
            SUBJECT,
            "an escaped guest cannot open files, but can reach some sockets",
            "run Linux 6.12 or newer",
        ),
        PathRulesSupport::Missing => Finding::limited(
            SUBJECT,
            "only the seccomp filters confine an escaped guest",
            TURN_ON,
        ),
    }
}
