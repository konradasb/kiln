//! Tests in a process of their own.
//!
//! The tests of a program run in parallel threads, so a process that one of them creates inherits
//! the open files of all others. Until it has closed them, a connection or a lock of another test
//! does not end. This crate separates a test that depends on such an end from all others.
#![forbid(unsafe_code)]
#![expect(
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

use std::any::type_name;
use std::env;
use std::process::Command;

/// The environment variable with the name of the test that has its own process.
const VARIABLE: &str = "KILN_TEST_IN_OWN_PROCESS";

/// Runs a test in a new process, without the other tests of this program. `test` must be a closure
/// in the test function itself, because its type contains the name of the test.
///
/// Code outside the closure runs in both processes.
#[track_caller]
pub fn in_own_process<T: FnOnce()>(test: T) {
    let name = name_of_test(type_name::<T>());
    if env::var_os(VARIABLE).is_some_and(|own| own == name) {
        return test();
    }
    let output = Command::new(env::current_exe().unwrap())
        .args([name, "--exact", "--include-ignored", "--nocapture"])
        .env(VARIABLE, name)
        .output()
        .unwrap();
    let printed = String::from_utf8_lossy(&output.stdout);
    print!("{printed}");
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        output.status.success(),
        "the test has failed in its own process: {}",
        output.status
    );
    // Without a test of this name, the program succeeds too.
    assert!(printed.contains(" 1 passed"), "{name} is not a test");
}

/// Returns the name of the test function that contains a closure, as the test program knows it:
/// without the name of the crate.
fn name_of_test(closure: &str) -> &str {
    let function = closure.split("::{{closure}}").next().unwrap_or(closure);
    function.split_once("::").map_or(function, |(_, name)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_runs_only_in_the_new_process() {
        let mut has_run = false;
        in_own_process(|| has_run = true);
        assert_eq!(has_run, env::var_os(VARIABLE).is_some());
    }

    #[test]
    #[should_panic(expected = "in its own process")]
    fn a_failure_in_the_new_process_is_one_of_the_test() {
        in_own_process(|| panic!("as the test wants"));
    }

    #[test]
    #[should_panic(expected = "is not a test")]
    fn a_closure_outside_a_test_is_refused() {
        fn outside() {
            in_own_process(|| ());
        }
        outside();
    }
}
