//! The results of the tests in the log of a test program.
//!
//! The programs are those of `lab/test-scripts/run-tests.sh`: Rust tests, and tests of the SDKs and
//! the examples in Go, Python and TypeScript. A log also contains the output of the tests.

/// The start of the last line that each language prints after all tests.
const ENDS: [&str; 4] = ["test result: ", "FAIL", "PASS", "# duration_ms "];

/// The results in a log.
#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct TestLog<'log> {
    /// The names of the tests that have passed.
    pub(super) passed: Vec<&'log str>,
    /// The names of the tests that have failed.
    pub(super) failed: Vec<&'log str>,
    /// Whether the program has run all tests. Otherwise, it exceeded its time limit or crashed.
    pub(super) is_complete: bool,
}

impl<'log> TestLog<'log> {
    /// Finds the results in a log.
    pub(super) fn parse(log: &'log str) -> Self {
        let mut lines = log.lines().rev();
        let last = lines.find(|line| !line.trim().is_empty());
        let is_complete = last.is_some_and(|last| ENDS.iter().any(|end| last.starts_with(end)));
        let mut failed: Vec<_> = log.lines().filter_map(failure).collect();
        if is_complete {
            failed.extend(rust_failures(log));
        } else {
            failed.extend(log.lines().filter_map(rust_failure));
        }
        let passed = log.lines().filter_map(success);
        Self {
            passed: passed.filter(|name| !failed.contains(name)).collect(),
            failed,
            is_complete,
        }
    }
}

/// Returns the names in the list of failures of a Rust program that has run all tests.
///
/// Some tests start their own program again, and the log then also contains the results of the
/// child. The last list is that of the program itself.
fn rust_failures(log: &str) -> impl Iterator<Item = &str> {
    let list = log.rsplit_once("\nfailures:\n").map(|(_, list)| list);
    let lines = list.into_iter().flat_map(str::lines);
    lines.map_while(|line| line.strip_prefix("    "))
}

/// Returns the name of the test in a line of a Rust program that reports a failure.
fn rust_failure(line: &str) -> Option<&str> {
    line.strip_prefix("test ")?.strip_suffix(" ... FAILED")
}

/// Returns the name of the test in a line of a Go, Python or TypeScript program that reports a
/// failure. Lines of a part of a test are indented.
fn failure(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix("not ok ") {
        return numbered(rest);
    }
    // Go and Python add the duration or the class in parentheses.
    let prefixes = ["--- FAIL: ", "FAIL: ", "ERROR: "];
    let rest = prefixes.iter().find_map(|start| line.strip_prefix(start))?;
    Some(rest.split_once(" (")?.0)
}

/// Returns the name of the test in a line that reports a success.
fn success(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix("ok ") {
        return numbered(rest);
    }
    if let Some(rest) = line.strip_prefix("--- PASS: ") {
        return Some(rest.split_once(" (")?.0);
    }
    let name = line.strip_suffix(" ... ok")?;
    match name.strip_prefix("test ") {
        Some(name) => Some(name),
        None => Some(name.split_once(" (")?.0),
    }
}

/// Returns the name after the number of a test in the Test Anything Protocol.
fn numbered(rest: &str) -> Option<&str> {
    let (number, name) = rest.split_once(" - ")?;
    number.parse::<u32>().ok()?;
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_results_of_a_rust_program_are_found() {
        let log = "\nrunning 3 tests\ntest one::first ... ok\ntest one::second ... FAILED\n\
                   test third ... ok\n\nfailures:\n\n---- one::second stdout ----\n    text\n\n\
                   failures:\n    one::second\n\n\
                   test result: FAILED. 2 passed; 1 failed; 0 ignored; finished in 0.1s\n\n";
        let expected = TestLog {
            passed: vec!["one::first", "third"],
            failed: vec!["one::second"],
            is_complete: true,
        };
        assert_eq!(TestLog::parse(log), expected);
    }

    #[test]
    fn a_child_that_passes_does_not_hide_the_failure_of_its_parent() {
        let log = "test forks::one ... ok\n\ntest result: ok. 1 passed; 0 failed\n\n\
                   test forks::one ... FAILED\n\nfailures:\n\nfailures:\n    forks::one\n\n\
                   test result: FAILED. 0 passed; 1 failed\n";
        let log = TestLog::parse(log);
        assert_eq!((log.passed, log.failed), (vec![], vec!["forks::one"]));
    }

    #[test]
    fn the_results_of_the_other_languages_are_found() {
        let go = "=== RUN   TestOne\n--- FAIL: TestOne (0.10s)\n    --- FAIL: TestOne/part (0.10s)\n\
                  --- PASS: TestTwo (1.00s)\nFAIL\n";
        let python = "test_one (vms.ForkTest.test_one) ... ERROR\n\
                      test_two (vms.ForkTest.test_two) ... ok\n\n\
                      ERROR: test_one (vms.ForkTest.test_one)\n\nRan 2 tests in 1s\n\n\
                      FAILED (errors=1)\n";
        let typescript = "TAP version 13\nnot ok 1 - a VM starts\n    not ok 1 - a part\n\
                          ok 2 - a VM stops\n# fail 1\n# duration_ms 21653.0\n";
        for (log, passed, failed) in [
            (go, "TestTwo", "TestOne"),
            (python, "test_two", "test_one"),
            (typescript, "a VM stops", "a VM starts"),
        ] {
            let expected = TestLog {
                passed: vec![passed],
                failed: vec![failed],
                is_complete: true,
            };
            assert_eq!(TestLog::parse(log), expected);
        }
    }

    #[test]
    fn an_interrupted_program_is_not_complete() {
        let stopped = "test one ... ok\nnot finished after 600 s:\nprocess 1 of 2\n  worker (S)\n";
        let crashed = "--- FAIL: TestOne (0.10s)\npanic: no such file\n\ngoroutine 1:\n";
        for log in ["", stopped, crashed] {
            assert!(!TestLog::parse(log).is_complete, "{log}");
        }
        let stopped = format!("test two ... FAILED\n{stopped}");
        assert_eq!(TestLog::parse(&stopped).failed, ["two"]);
    }
}
