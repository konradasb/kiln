//! The comparison of test results with the expected failures of a host kernel.

use std::collections::BTreeSet;
use std::fmt::{self, Display, Formatter};
use std::path::Path;
use std::{fs, io};

use super::HostKernel;
use super::expected_failures::{ExpectedFailure, expected_failures};
use super::test_log::TestLog;
use crate::environment::JobOutcome;

/// The file in which `lab/test-scripts/run-tests.sh` lists the failed programs.
const FAILED_PROGRAMS: &str = "failed-programs";

/// The results of all test programs on a host kernel.
#[derive(Debug, Default)]
pub(super) struct TestReport {
    /// The expected failures, with their reasons.
    expected: Vec<String>,
    /// The other failures.
    unexpected: Vec<String>,
    /// The tests that have passed, although a failure was expected.
    passed: Vec<String>,
}

impl TestReport {
    /// Reads the logs in a directory. `outcome` is that of the script that has run the programs.
    pub(super) fn read(
        kernel: HostKernel,
        logs: &Path,
        outcome: JobOutcome,
    ) -> Result<Self, io::Error> {
        let failed = match fs::read_to_string(logs.join(FAILED_PROGRAMS)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            failed => failed?,
        };
        let failed: BTreeSet<&str> = failed.lines().collect();
        let expected = expected_failures(kernel);
        let mut report = Self::default();
        if failed.is_empty() && outcome == JobOutcome::Failed {
            let message = "the test script failed, but no test program did: see its output";
            report.unexpected.push(message.to_owned());
        }
        let listed = expected.iter().map(|failure| failure.program);
        let programs: BTreeSet<&str> = failed.iter().copied().chain(listed).collect();
        for program in programs {
            let has_failed = failed.contains(program);
            match fs::read(logs.join(format!("{program}.log"))) {
                Ok(log) => {
                    let log = String::from_utf8_lossy(&log);
                    report.add(program, &TestLog::parse(&log), has_failed, &expected);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    // A program that has not failed has no log if it was not built.
                    if has_failed {
                        report.unexpected.push(format!("{program} was not run"));
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(report)
    }

    /// Adds the results of a program.
    fn add(
        &mut self,
        program: &str,
        log: &TestLog<'_>,
        has_failed: bool,
        expected: &[ExpectedFailure],
    ) {
        let find = |test: &str| {
            let mut expected = expected.iter();
            expected.find(|failure| failure.program == program && failure.test == test)
        };
        for test in &log.failed {
            match find(test) {
                Some(ExpectedFailure { reason, .. }) => {
                    self.expected.push(format!("{program} {test}: {reason}"));
                }
                None => self.unexpected.push(format!("{program} {test}")),
            }
        }
        if has_failed && !log.is_complete {
            let message = "has not run all tests: it crashed or exceeded its time limit";
            self.unexpected.push(format!("{program} {message}"));
        } else if has_failed && log.failed.is_empty() {
            let message = "failed, but none of its tests did: see the output above";
            self.unexpected.push(format!("{program} {message}"));
        }
        let passed = log.passed.iter().filter(|test| find(test).is_some());
        self.passed
            .extend(passed.map(|test| format!("{program} {test}")));
    }

    /// Returns whether a failure is not in the list of the kernel.
    pub(super) fn has_unexpected_failures(&self) -> bool {
        !self.unexpected.is_empty()
    }
}

impl Display for TestReport {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        for (title, lines) in [
            ("expected failures", &self.expected),
            ("passed, although a failure was expected", &self.passed),
            ("unexpected failures", &self.unexpected),
        ] {
            writeln!(formatter, "{title}: {}", lines.len())?;
            for line in lines {
                writeln!(formatter, "  {line}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    use kiln_test_files::TestDirectory;

    use super::*;

    /// A test that fails in every nested VM, and its program.
    const LISTED: (&str, &str) = (
        "background",
        "guest_clock::a_restored_guest_can_keep_its_own_time",
    );

    /// Returns the report for these logs, whose programs have all failed or all succeeded.
    fn report(name: &str, logs: &[(&str, String)], outcome: JobOutcome) -> TestReport {
        let directory = TestDirectory::new(&format!("report-{name}"));
        for (program, log) in logs {
            fs::write(directory.join(format!("{program}.log")), log).unwrap();
        }
        if outcome == JobOutcome::Failed {
            let failed: Vec<_> = logs.iter().map(|(name, _)| *name).collect();
            fs::write(directory.join(FAILED_PROGRAMS), failed.join("\n")).unwrap();
        }
        let report = TestReport::read(HostKernel::Linux7_3, &directory, outcome);
        report.unwrap()
    }

    /// Returns the log of a Rust program with these failed tests.
    fn log(failed: &[&str]) -> String {
        let names = failed.join("\n    ");
        format!("\nfailures:\n    {names}\n\ntest result: FAILED. 9 passed\n")
    }

    #[test]
    fn only_listed_failures_are_expected() {
        let (program, listed) = LISTED;
        let logs = [(program, log(&[listed, "networks::other"]))];
        let report = report("listed", &logs, JobOutcome::Failed);
        assert_eq!(report.expected.len(), 1);
        assert!(report.expected[0].starts_with(&format!("{program} {listed}: ")));
        assert_eq!(report.unexpected, ["background networks::other"]);
        assert!(report.has_unexpected_failures());
        let text = report.to_string();
        assert!(text.contains("unexpected failures: 1\n  background networks::other\n"));
    }

    #[test]
    fn a_listed_test_of_another_program_is_not_expected() {
        let logs = [("jail", log(&[LISTED.1]))];
        let report = report("other", &logs, JobOutcome::Failed);
        assert!(report.expected.is_empty() && report.has_unexpected_failures());
    }

    #[test]
    fn a_listed_test_that_passes_is_reported() {
        let (program, listed) = LISTED;
        let text = format!("test {listed} ... ok\ntest result: ok. 1 passed\n");
        let report = report("passed", &[(program, text)], JobOutcome::Succeeded);
        assert_eq!(report.passed, [format!("{program} {listed}")]);
        assert!(!report.has_unexpected_failures());
    }

    #[test]
    fn a_program_that_was_not_run_is_unexpected() {
        let (program, listed) = LISTED;
        let directory = TestDirectory::new("report-not-run");
        fs::write(directory.join(format!("{program}.log")), log(&[listed])).unwrap();
        let failed = format!("{program}\njail\n");
        fs::write(directory.join(FAILED_PROGRAMS), failed).unwrap();
        let report = TestReport::read(HostKernel::Linux7_3, &directory, JobOutcome::Failed);
        assert_eq!(report.unwrap().unexpected, ["jail was not run"]);
    }

    #[test]
    fn a_failure_without_a_failed_test_is_unexpected() {
        let (program, listed) = LISTED;
        let interrupted = format!("--- FAIL: {listed} (0.1s)\nnot finished after 600 s:\n");
        let passed = "test one ... ok\ntest result: ok. 1 passed\n".to_owned();
        for (name, logs) in [
            ("interrupted", vec![(program, interrupted)]),
            ("files", vec![(program, passed)]),
            ("script", vec![]),
        ] {
            let report = report(name, &logs, JobOutcome::Failed);
            assert_eq!(report.unexpected.len(), 1, "{name}: {report}");
        }
    }
}
