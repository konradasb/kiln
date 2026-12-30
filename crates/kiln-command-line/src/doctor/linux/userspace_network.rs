//! The check for passt, which provides userspace networks.

use kiln_user_network::Installation;

use crate::doctor::finding::Finding;

/// Searches for the program, and checks its version.
pub(super) fn check() -> Finding {
    finding(Installation::of_this_host())
}

/// Returns the finding for the state of the program.
fn finding(installation: Installation) -> Finding {
    /// The part of the host.
    const SUBJECT: &str = "passt";
    match installation {
        Installation::Recent => {
            Finding::good(SUBJECT, "installed, for networks without privileges")
        }
        Installation::Outdated => Finding::limited(
            SUBJECT,
            "older than May 2026, so uploads of guests without privileges are slow",
            "install version 2026_05_07 or later from https://passt.top",
        ),
        Installation::Missing => Finding::limited(
            SUBJECT,
            "not installed, so networks require privileges",
            "install the package `passt` of your distribution",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doctor::finding::Verdict;

    #[test]
    fn a_host_without_a_recent_passt_can_run_vms() {
        assert_eq!(finding(Installation::Recent).verdict, Verdict::Good);
        assert_eq!(finding(Installation::Outdated).verdict, Verdict::Limited);
        assert_eq!(finding(Installation::Missing).verdict, Verdict::Limited);
    }
}
