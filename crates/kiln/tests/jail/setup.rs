//! Tests of the setup of a jail: files that exist in its root directory, and its failures.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::process::{Command, Output, Stdio};

use kiln_lab_files::{kiln_program, run_program};
use kiln_test_files::unused_path;

use super::{Emptied, GROUP, Jailed, Root, USER, ask, request};

/// A compromised VM could leave links for the next process in the same directory.
#[test]
#[ignore = "needs a lab host"]
fn links_in_the_root_directory_do_not_leave_the_jail() {
    let root = Root::new();
    let outside = unused_path("outside");
    fs::create_dir(&outside).unwrap();
    let outside = Emptied(outside);
    let owner = fs::metadata(&outside.0).unwrap().uid();
    symlink(&outside.0, root.0.join("run")).unwrap();
    let Output { status, stderr, .. } = run_program(&mut root.jail()).unwrap();
    let error = String::from_utf8(stderr).unwrap();
    assert_eq!(status.code(), Some(3), "{error}");
    // The link still exists, but its target does not exist in the jail.
    assert!(error.contains("/run/api.sock"), "{error}");
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 0);
    assert_eq!(fs::metadata(&outside.0).unwrap().uid(), owner);
}

#[test]
#[ignore = "needs a lab host"]
fn existing_files_in_the_root_directory_remain() {
    let root = Root::new();
    for directory in ["dev", "run"] {
        fs::create_dir(root.0.join(directory)).unwrap();
    }
    chown(root.0.join("run"), Some(USER), Some(GROUP)).unwrap();
    let not_kvm = root.0.join("dev/kvm");
    fs::write(&not_kvm, "not KVM").unwrap();
    // With write access, Kiln could open the file, and would report another error.
    fs::set_permissions(not_kvm, fs::Permissions::from_mode(0o644)).unwrap();
    let jailed = Jailed::start(&root, &mut root.jail());
    assert_eq!(
        fs::read_to_string(root.0.join("dev/kvm")).unwrap(),
        "not KVM"
    );
    let problem = ask(&root.api(), "POST", "/v1/vms", &request("true").to_string());
    assert_eq!(problem["code"], "KILN-E0101", "{problem}");
    drop(jailed);
}

#[test]
#[ignore = "needs a lab host"]
fn the_working_directory_can_be_the_root_directory() {
    let root = Root::new();
    let mut jail = Command::new(kiln_program());
    jail.args(["jail", "--root", ".", "--user", &format!("{USER}:{GROUP}")]);
    jail.current_dir(&*root.0).stdin(Stdio::null());
    drop(Jailed::start(&root, &mut jail));
}

#[test]
#[ignore = "needs a lab host"]
fn a_failed_jail_setup_has_a_distinct_exit_code() {
    let root = Root::new();
    let refusal = |arguments: &[&str]| {
        let output = run_program(root.jail().args(arguments)).unwrap();
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    for (arguments, code) in [
        (&["--network-namespace", "/nowhere"][..], "KILN-E0804"),
        (&["--cgroup", "../web"], "KILN-E0803"),
        (&["--open-files", "18446744073709551614"], "KILN-E0805"),
    ] {
        let error = refusal(arguments);
        assert!(error.contains(code), "{error}");
    }
    let mut nowhere = Command::new(kiln_program());
    nowhere.args(["jail", "--root", "/nowhere", "--user", "1000"]);
    nowhere.stdin(Stdio::null());
    let error = String::from_utf8(run_program(&mut nowhere).unwrap().stderr).unwrap();
    assert!(error.contains("KILN-E0802"), "{error}");
    let mut root_itself = Command::new(kiln_program());
    root_itself.args(["jail", "--root", "/", "--user", "0"]);
    root_itself.stdin(Stdio::null());
    assert_eq!(
        run_program(&mut root_itself).unwrap().status.code(),
        Some(2)
    );
}
