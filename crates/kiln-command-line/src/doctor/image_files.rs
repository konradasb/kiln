//! The check for the kernel and the guest agent for VMs from container images.

use crate::doctor::finding::Finding;
use crate::failure::Failure;
use crate::image_vm::BootFiles;

/// Searches for both files.
pub(super) fn check() -> Finding {
    finding(BootFiles::find(None).map(drop))
}

/// Returns the finding for the result of the search.
fn finding(result: Result<(), Failure>) -> Finding {
    /// The part of the host.
    const SUBJECT: &str = "containers";
    match result {
        Ok(()) => Finding::good(
            SUBJECT,
            "the kernel and the guest agent for container images are installed",
        ),
        Err(failure) => Finding::limited(
            SUBJECT,
            failure.detail,
            failure
                .fix
                .unwrap_or_else(|| "install the complete release of Kiln".to_owned()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use kiln_error_codes::ErrorCode;

    use super::*;
    use crate::doctor::finding::Verdict;

    #[test]
    fn a_host_without_the_files_can_run_other_vms() {
        assert_eq!(finding(Ok(())).verdict, Verdict::Good);
        let failure = Failure {
            code: ErrorCode::BootFilesNotFound,
            detail: "absent".to_owned(),
            fix: None,
        };
        assert_eq!(finding(Err(failure)).verdict, Verdict::Limited);
    }
}
