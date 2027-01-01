//! Tests of the part of `lab/test-scripts/run-tests.sh` that finds the tests that skipped
//! themselves. They count as successful, so nobody would notice that they never run.
#![expect(clippy::unwrap_used, reason = "a failure of a test may panic")]

use std::fs;
use std::path::Path;
use std::process::{self, Command};

/// The log of a Rust program with `--show-output`. The output of the second test contains the
/// results of a child.
const RUST: &str = "
running 3 tests
test one::first ... ok
test second ... ok
test third ... FAILED

successes:

---- one::first stdout ----
skipped: this host has no PCI device

---- second stdout ----
text

failures:
    child


successes:
    one::first
    second

failures:

---- third stdout ----
skipped two lines

failures:
    third

test result: FAILED. 2 passed; 1 failed; 0 ignored
";

/// The same log without the output of the successful tests.
const RUST_WITHOUT_SUCCESSES: &str = "
running 3 tests
test one::first ... ok
test second ... ok
test third ... FAILED

failures:

---- third stdout ----
skipped two lines

failures:
    third

test result: FAILED. 2 passed; 1 failed; 0 ignored
";

/// Runs the function of the script for a log. Returns the log afterwards, and the skipped tests.
fn record(log: &str) -> (String, String) {
    let directory = std::env::temp_dir().join(format!("kiln-skipped-{}", process::id()));
    fs::create_dir_all(directory.join("test-logs")).unwrap();
    fs::write(directory.join("test-logs/program.log"), log).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lab/test-scripts/run-tests.sh");
    let script = fs::read_to_string(script).unwrap();
    let (_, function) = script.split_once("\nrecord_skipped_tests() {\n").unwrap();
    let (function, _) = function.split_once("\n}\n").unwrap();
    let commands = format!(
        "record_skipped_tests() {{\n{function}\n}}\n\
         record_skipped_tests program test-logs/program.log"
    );
    let status = Command::new("bash")
        .args(["-euc", &commands])
        .current_dir(&directory)
        .status();
    assert!(status.unwrap().success());
    let read = |name: &str| fs::read_to_string(directory.join("test-logs").join(name));
    let result = (
        read("program.log").unwrap(),
        read("skipped-tests").unwrap_or_default(),
    );
    fs::remove_dir_all(directory).unwrap();
    result
}

#[test]
fn skipped_tests_are_found_in_all_languages() {
    let (log, skipped) = record(RUST);
    assert_eq!(log, RUST_WITHOUT_SUCCESSES);
    let expected = "program, one::first: skipped: this host has no PCI device\n";
    assert_eq!(skipped, expected);

    for (log, expected) in [
        (
            "=== RUN   TestOne\n    host_test.go:54: needs a lab host\n--- SKIP: TestOne (0.00s)\n\
             PASS\n",
            "program, TestOne: host_test.go:54: needs a lab host\n",
        ),
        (
            "test_one (files.Test.test_one) ... skipped 'only Linux has O_DIRECT'\nOK\n",
            "program, test_one (files.Test.test_one) ... skipped 'only Linux has O_DIRECT'\n",
        ),
        (
            "TAP version 13\nok 1 - a file # SKIP no direct I/O\n",
            "program, ok 1 - a file # SKIP no direct I/O\n",
        ),
        ("test one ... ok\n\ntest result: ok. 1 passed\n", ""),
    ] {
        assert_eq!(record(log), (log.to_owned(), expected.to_owned()));
    }
}
