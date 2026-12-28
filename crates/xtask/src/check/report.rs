//! The report of the checks.

use std::fmt::Write as _;
use std::process::Output;
use std::time::Duration;

/// The result of a check.
pub(super) struct Report {
    /// The name of the check.
    pub(super) name: &'static str,
    /// Whether the check found no problem.
    pub(super) has_passed: bool,
    /// The output of its program.
    pub(super) output: Output,
    /// Its duration.
    pub(super) elapsed: Duration,
}

/// Returns a line for each check, and then the output of the failed checks, so that a failure is at
/// the end and not between other results.
pub(super) fn text(reports: &[Report]) -> String {
    let mut text = String::new();
    for report in reports {
        let verdict = if report.has_passed { "ok" } else { "FAILED" };
        let seconds = report.elapsed.as_secs_f64();
        // Writes to a string do not fail.
        let _ = writeln!(text, "{:<25} {verdict} ({seconds:.1} s)", report.name);
    }
    for report in reports.iter().filter(|report| !report.has_passed) {
        let _ = writeln!(text, "\n--- {} ---", report.name);
        // Cargo and Go print the progress of a build to the standard error, and then a failed test
        // to the standard output.
        text.push_str(&String::from_utf8_lossy(&report.output.stderr));
        text.push_str(&String::from_utf8_lossy(&report.output.stdout));
    }
    text
}

#[cfg(test)]
mod tests {
    use std::process::ExitStatus;

    use super::*;

    #[test]
    fn the_report_ends_with_the_failure() {
        let report = |name, has_passed| Report {
            name,
            has_passed,
            output: Output {
                status: ExitStatus::default(),
                stdout: b"test failed\n".to_vec(),
                stderr: b"Compiling\n".to_vec(),
            },
            elapsed: Duration::from_millis(1_500),
        };
        let reports = [report("tests", false), report("website", true)];
        let expected = "tests                     FAILED (1.5 s)\n\
                        website                   ok (1.5 s)\n\
                        \n--- tests ---\nCompiling\ntest failed\n";
        assert_eq!(text(&reports), expected);
    }
}
