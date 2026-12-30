//! Tests of background VMs after a restart of the host, which ends all processes and empties the
//! runtime directory.

use std::fs;
use std::process::Stdio;

use kiln_lab_files::{end_of, wait_until};
use serde_json::json;

use crate::images::{IMAGE, import, vms_with_files};
use crate::kill;
use crate::user::{COUNT, Outcome, User};

/// Returns the name and the state of a stopped VM, as in [`User::list`].
fn stopped(name: &str) -> (String, String) {
    (name.to_owned(), "stopped".to_owned())
}

#[test]
#[ignore = "needs a lab host"]
fn background_vms_and_their_children_start_again() {
    let user = User::new();
    let forkable = "--set=lifecycle.forkable=true";
    user.run_script(&["run", "--detach", forkable], "web", COUNT);
    user.wait_for_output("web", "COUNT 3\r\n");
    user.kiln(&["fork", "web"]);
    let spec = user.inspect("web-1")["spec"].clone();
    user.restart_host();

    assert_eq!(user.list(), [stopped("web"), stopped("web-1")]);
    let vm = user.inspect("web-1");
    assert_eq!(vm["stop"]["problem"]["code"], "KILN-E0306");
    assert_eq!(vm["spec"], spec);
    assert_eq!(user.kiln(&["logs", "web-1"]), "");
    let same_name = user.script_command(&["run", "--detach"], "web", COUNT, &[]);
    assert_eq!(Outcome::of(same_name).code, Some(5));

    // The first command after the restart can also be another one than `ps`.
    user.empty_runtime_directory();
    user.kiln(&["start", "web-1"]);
    user.wait_for_output("web-1", "COUNT 3\r\n");
    user.kiln(&["rm", "web"]);
    user.restart_host();
    assert_eq!(user.list(), [stopped("web-1")]);
    assert_eq!(user.kiln(&["rm", "--stopped"]), "web-1\n");
    user.expect_no_vms();
    assert_eq!(vms_with_files(&user), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_in_the_foreground_does_not_return() {
    let user = User::new();
    let mut command = user.script_command(&["run"], "web", COUNT, &[]);
    let mut process = command.stdout(Stdio::null()).spawn().unwrap();
    wait_until("the VM", || user.list().len() == 1);
    process.kill().unwrap();
    end_of(&mut process).unwrap();
    user.empty_runtime_directory();
    assert_eq!(user.list(), []);
}

#[test]
#[ignore = "needs a lab host"]
fn a_damaged_record_is_reported() {
    let user = User::new();
    for name in ["web", "db"] {
        user.run_script(&["run", "--detach"], name, COUNT);
    }
    user.restart_host();
    let record = user.directory.join("images/vms/web/vm.json");
    fs::write(&record, "{").unwrap();
    let list = user.try_kiln(&["ps"]);
    assert_eq!(list.code, Some(0), "{list:?}");
    assert!(list.output.contains("db"), "{list:?}");
    assert!(list.error.contains("warning: `web`"), "{list:?}");
    user.expect_failure(&["start", "web"], 3, "kiln rm web");
    assert_eq!(fs::read(&record).unwrap(), b"{");
    user.kiln(&["rm", "web"]);
    assert_eq!(user.list(), [stopped("db")]);
    user.kiln(&["rm", "db"]);
    assert_eq!(vms_with_files(&user), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_without_its_runtime_directory_runs_only_once() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    let process = user.inspect("web")["process"]["id"].clone();
    // `systemd` removes the directory when the user has logged out. The process continues.
    user.empty_runtime_directory();
    for command in ["start", "rm"] {
        user.expect_failure(&[command, "web"], 3, &format!("kill {process}"));
    }
    kill(&process);
    wait_until("the end of the process", || {
        user.try_kiln(&["start", "web"]).code == Some(0)
    });
    user.wait_for_output("web", "COUNT 3\r\n");
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_keeps_its_image_store() {
    let user = User::new();
    let other = user.directory.join("other");
    let with_other_store = |arguments: &[&str]| {
        let mut command = user.command(arguments);
        command.env("KILN_IMAGES", &other);
        let outcome = Outcome::of(command);
        assert_eq!(outcome.code, Some(0), "{arguments:?}: {outcome:?}");
    };
    let script = "echo READY; while true; do busybox usleep 10000; done";
    import(&user, &json!({ "Cmd": ["sh", "-c", script] }));
    let forkable = "--set=lifecycle.forkable=true";
    user.kiln(&["run", "--detach", forkable, "--name=web", IMAGE]);
    user.wait_for_output("web", "READY\n");
    with_other_store(&["fork", "web"]);
    user.restart_host();
    assert_eq!(user.list(), [stopped("web"), stopped("web-1")]);
    with_other_store(&["start", "web-1"]);
    user.wait_for_output("web-1", "READY\n");
    assert!(!other.exists());
    with_other_store(&["rm", "--force", "web-1", "web"]);
    user.expect_no_vms();
    assert_eq!(vms_with_files(&user), 0);

    // A migrated VM belongs to the store of the process at the destination.
    with_other_store(&["serve", "--detach", "--name=moved"]);
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.kiln(&["migrate", "web", "moved"]);
    assert!(other.join("vms/moved/vm.json").exists());
    user.kiln(&["rm", "--force", "moved"]);
    user.expect_no_vms();
    assert_eq!(fs::read_dir(other.join("vms")).unwrap().count(), 0);
}
