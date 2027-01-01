//! The check of `io_uring`, which disks use if the host permits it.

use std::io;

use io_uring::IoUring;

use super::host_files::permanent_setting;
use crate::doctor::finding::Finding;

/// Tests the creation of a ring.
pub(super) fn check() -> Finding {
    finding(IoUring::new(1).map(drop))
}

/// Returns the finding for the outcome of the test.
pub(super) fn finding(result: io::Result<()>) -> Finding {
    /// The part of the host.
    const SUBJECT: &str = "io_uring";
    match result {
        Ok(()) => Finding::good(SUBJECT, "disks can use it"),
        Err(error) => Finding::limited(
            SUBJECT,
            format!(
                "the host does not permit io_uring: {error}. Disks use synchronous I/O, with a thread for each \
                 queue"
            ),
            "sudo sysctl kernel.io_uring_disabled=0, and allow it in a container's seccomp profile",
        )
        .with_permanent_fix(permanent_setting("kernel.io_uring_disabled=0")),
    }
}
