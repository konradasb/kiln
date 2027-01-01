//! Tests of background VMs whose guest kernel panics, and of crash dumps.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use kiln_lab_files::{lab_kernel, lab_root_disk, run_program, wait_until};
use serde_json::Value;

use crate::user::{COUNT, User};

/// Runs a guest without an init program, whose kernel halts after the panic.
pub(crate) fn run(user: &User, flags: &[&str]) {
    let kernel = format!("--kernel={}", lab_kernel().display());
    let disk = format!("--disk=read_only=true,path={}", lab_root_disk().display());
    let guest = "--extra-arguments=panic=0 init=/nowhere";
    let how = ["run", "--detach", "--name=web", "--memory=128MiB"];
    let vm = [&*kernel, &disk, guest];
    user.kiln(&[&how, &vm[..], flags].concat());
}

/// Returns the types of the events of the VM.
pub(crate) fn events(user: &User) -> Vec<String> {
    let events = user.kiln(&["events", "--output=json", "web"]);
    let events = events.lines().map(serde_json::from_str::<Value>);
    events
        .map(|event| event.unwrap()["type"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
#[ignore = "needs a lab host"]
fn a_halted_guest_is_listed_as_panicked() {
    let user = User::new();
    run(&user, &[]);
    wait_until("the panic is reported", || {
        user.inspect("web")["panicked"] == true
    });
    let list = user.kiln(&["ps"]);
    assert!(list.contains("running (panicked)"), "{list}");
    user.kiln(&["stop", "--force", "web"]);
    assert_eq!(user.inspect("web")["stop"]["reason"], "killed");
    assert_eq!(events(&user), ["created", "started", "panicked", "stopped"]);
    user.kiln(&["rm", "web"]);
}

#[test]
#[ignore = "needs a lab host"]
fn a_background_vm_can_stop_at_a_panic() {
    let user = User::new();
    run(&user, &["--set=lifecycle.on_panic=stop"]);
    let vm = user.wait_for_state("web", "stopped");
    assert_eq!(vm["stop"]["reason"], "crashed");
    assert_eq!(vm["stop"]["problem"]["code"], "KILN-E0907");
    assert_eq!(events(&user), ["created", "started", "panicked", "stopped"]);
    let logs = user.kiln(&["logs", "web"]);
    assert!(logs.contains("Kernel panic - not syncing"), "{logs}");
    // No client has asked for the cause.
    let logs = user.kiln(&["logs", "--kiln", "web"]);
    assert!(logs.contains("KILN-E0907"), "{logs}");
    user.kiln(&["rm", "web"]);
}

/// The first bytes of every dump.
const ELF: &[u8] = b"\x7fELF";

#[test]
#[ignore = "needs a lab host"]
fn a_panic_of_a_background_vm_leaves_a_crash_dump() {
    let user = User::new();
    let dump = user.directory.join("web.core");
    let flag = format!("--set=lifecycle.panic_dump={}", dump.display());
    run(&user, &[&flag, "--set=lifecycle.on_panic=stop"]);
    user.wait_for_state("web", "stopped");
    assert_eq!(
        events(&user),
        ["created", "started", "panicked", "paused", "stopped"]
    );
    assert!(fs::read(&dump).unwrap().starts_with(ELF));
    let mode = fs::metadata(&dump).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let metrics = user.kiln(&["metrics", "web"]);
    let labels = r#"vm="web",operation="panic_dump",result="completed""#;
    let sample = format!("kiln_vm_operations_total{{{labels}}} 1");
    assert!(metrics.lines().any(|line| line == sample), "{metrics}");
    user.kiln(&["rm", "web"]);
}

#[test]
#[ignore = "needs a lab host"]
fn a_panic_of_a_background_vm_leaves_a_snapshot() {
    let user = User::new();
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let (snapshot, dump) = (path("web.panic"), path("web.core"));
    let flag = format!("--set=lifecycle.panic_snapshot={snapshot}");
    run(&user, &[&flag, "--set=lifecycle.on_panic=stop"]);
    user.wait_for_state("web", "stopped");
    let expected = ["created", "started", "panicked", "paused", "stopped"];
    assert_eq!(events(&user), expected);
    let state = fs::read(format!("{snapshot}/state")).unwrap();
    for file in fs::read_dir(&snapshot).unwrap() {
        let mode = file.unwrap().metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // The guest is examined at the panic.
    user.kiln(&["snapshot", "restore", "--paused", "--name=copy", &snapshot]);
    assert_eq!(user.inspect("copy")["panicked"], true);
    user.kiln(&["dump", "copy", &dump]);
    assert!(fs::read(&dump).unwrap().starts_with(ELF));
    user.kiln(&["rm", "--force", "copy"]);

    // The new process of the VM keeps the snapshot.
    user.kiln(&["start", "web"]);
    wait_until("the VM panics again", || {
        user.inspect("web")["stop"]["reason"] == "crashed"
    });
    assert_eq!(fs::read(format!("{snapshot}/state")).unwrap(), state);
    user.kiln(&["rm", "web"]);
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_vm_can_be_dumped() {
    let user = User::new();
    user.run_script(&["create"], "web", COUNT);
    let path = user.directory.join("web.core");
    let file = path.to_str().unwrap();
    user.expect_failure(&["dump", "web", file], 5, "KILN-E0301");
    assert!(!path.exists());
    user.kiln(&["start", "web"]);
    user.wait_for_output("web", "COUNT 20\r\n");
    user.kiln(&["dump", "web", file]);
    assert!(fs::read(&path).unwrap().starts_with(ELF));
    // An existing file is not replaced.
    user.expect_failure(&["dump", "web", file], 1, "KILN-E0503");
    assert!(fs::read(&path).unwrap().starts_with(ELF));
    let output = run_program(&mut user.command(&["dump", "web", "-"])).unwrap();
    assert!(output.status.success());
    assert!(output.stdout.starts_with(ELF));
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert_eq!(user.inspect("web")["state"], "running");
    user.kiln(&["rm", "--force", "web"]);
}
