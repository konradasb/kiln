//! Tests of `kiln ps` with files that Kiln cannot use.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use kiln_lab_files::{kiln_program, run_program};
use kiln_test_files::TestDirectory;

/// Returns the path of `kiln`. On Linux, another host than the one that builds it runs the tests.
fn program() -> PathBuf {
    if cfg!(target_os = "macos") {
        env!("CARGO_BIN_EXE_kiln").into()
    } else {
        kiln_program()
    }
}

#[test]
#[cfg_attr(target_os = "linux", ignore = "needs a lab host")]
fn a_damaged_record_of_a_child_causes_one_warning() {
    let directory = TestDirectory::new("listing");
    let child = directory.join("kiln/child");
    fs::create_dir_all(&child).unwrap();
    fs::write(child.join("vm.json.fork"), "{").unwrap();
    let mut command = Command::new(program());
    let command = command
        .arg("ps")
        .env("XDG_RUNTIME_DIR", directory.as_os_str())
        .env("HOME", directory.as_os_str())
        .env_remove("XDG_DATA_HOME");
    let output = run_program(command).unwrap();
    assert!(output.status.success(), "{output:?}");
    let errors = String::from_utf8(output.stderr).unwrap();
    assert_eq!(errors.matches("`child`").count(), 1, "{errors}");
}
