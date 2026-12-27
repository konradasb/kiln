//! Tests in a process of their own.
//!
//! The standard library takes a global lock at the start and at the end of each thread. If another
//! thread holds the lock during a fork, it stays locked in the child, and no thread of the child
//! can start. A VM process has no such thread, because its threads run as long as the VM. The
//! process of a parallel test run has many.

use std::env::{current_exe, var_os};
use std::process::Command;
use std::thread;

/// The environment variable that marks a process with a single test. Without it, each process would
/// start another one, without end.
const MARK: &str = "KILN_TEST_RUNS_ALONE";

/// Runs the calling test in a new process without other tests, and returns true. Returns false in
/// that process, where the caller has to continue.
///
/// Every test that forks a VM begins with this call.
pub(crate) fn has_run_alone() -> bool {
    has_run_with(Command::new(current_exe().unwrap()))
}

/// Does the same as [`has_run_alone`] with a command that starts this program. The command passes
/// its additional arguments on to the program.
pub(crate) fn has_run_with(mut command: Command) -> bool {
    if var_os(MARK).is_some() {
        return false;
    }
    let test = thread::current();
    let output = command
        .args([test.name().unwrap(), "--exact", "--include-ignored"])
        .env(MARK, "")
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && report.contains("1 passed"),
        "{report}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}
