//! A test of the exit codes of children. The setting applies to the whole process, so this must be
//! the only test in this file.
#![cfg(target_os = "linux")]

use std::process::Command;

use kiln_fork::{forget_children, remember_children};

#[test]
fn exit_codes_are_available_again() {
    let exit_code = || Command::new("false").status().map(|status| status.code());
    forget_children().unwrap();
    exit_code().unwrap_err();
    remember_children().unwrap();
    assert_eq!(exit_code().unwrap(), Some(1));
}
