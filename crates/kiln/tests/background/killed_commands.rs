//! Tests of VMs whose command was killed between two steps.
//!
//! A kill at a random time rarely hits these steps. The tests therefore perform the steps of the
//! command before the kill themselves, or restore the files that it would have left.

use std::fs::{self, DirBuilder, File};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use kiln_lab_files::{end_of, kiln_program, lab_kernel, wait_until};
use kiln_sdk::spec::VmSpec;
use kiln_sdk::{Client, CreateVm};

use serde_json::{Value, json};

use crate::forks::COUNT_ON_DISK;
use crate::kill;
use crate::snapshots::wait_until_it_counts;
use crate::user::{COUNT, FORKABLE, User};

/// Starts a command that reserves the name `web` and starts its process, as `kiln create` does, and
/// then waits. Returns the command and the API socket.
fn creator(user: &User) -> (Child, PathBuf) {
    let directory = user.directory.join("kiln/web");
    let mut builder = DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(&directory).unwrap();
    for log in ["console.log", "kiln.log"] {
        File::create(directory.join(log)).unwrap();
    }
    let lock = directory.join("lock");
    File::create(&lock).unwrap();
    let socket = directory.join("api.sock");
    let mut command = Command::new("/bin/sh");
    // The lock belongs to the open file, which both processes share.
    let script = "exec 3<\"$2\"; flock -n 3 || exit 1; \
                  KILN_CREATOR=$$ \"$0\" serve --socket \"$1\" <&3 >/dev/null 2>&1 & wait";
    command.args(["-c", script]);
    command.arg(kiln_program()).arg(&socket).arg(&lock);
    user.select_directories(&mut command);
    let creator = command.stdin(Stdio::null()).spawn().unwrap();
    wait_until("the process of the VM responds", || {
        Client::new(&socket).vms().is_ok()
    });
    (creator, socket)
}

/// Kills a command.
fn kill_command(command: &mut Child) {
    command.kill().unwrap();
    assert_eq!(end_of(command).unwrap().signal(), Some(9));
}

#[test]
#[ignore = "needs a lab host"]
fn a_process_without_a_vm_ends_with_its_command() {
    let user = User::new();
    let (mut creator, socket) = creator(&user);
    kill_command(&mut creator);
    wait_until("the end of the process", || {
        Client::new(&socket).vms().is_err()
    });
    assert_eq!(user.list(), []);
    // The name is free again.
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_of_a_killed_command_can_be_found_and_removed() {
    let user = User::new();
    let (mut creator, socket) = creator(&user);
    let mut spec = VmSpec {
        name: Some("web".to_owned()),
        ..VmSpec::default()
    };
    spec.boot.kernel = Some(lab_kernel());
    Client::new(&socket).create(&CreateVm::new(spec)).unwrap();
    kill_command(&mut creator);

    assert_eq!(user.list(), [("web".to_owned(), "created".to_owned())]);
    let process = user.inspect("web")["process"]["id"].clone();
    assert!(user.directory.join("images/vms/web/vm.json").exists());
    user.kiln(&["rm", "--force", "web"]);
    wait_until("the end of the process", || {
        !Path::new(&format!("/proc/{process}")).exists()
    });
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_killed_fork_loses_neither_data_nor_children() {
    let user = User::new();
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let [disk, overlay] = ["disk", "web.overlay"].map(path);
    File::create(&disk).unwrap().set_len(1 << 20).unwrap();
    let kept = format!("--disk=path={disk},overlay={overlay}");
    // The test kills the process, which then loses writes without a flush.
    let script = COUNT_ON_DISK.replace("conv=sync", "conv=sync,fsync");
    user.run_script_with(&["run", "--detach", FORKABLE], "web", &script, &[&kept]);
    user.wait_for_output("web", "COUNT 20\r\n");
    let records = ["kiln/web/vm.json", "images/vms/web/vm.json"].map(path);
    let before = records.each_ref().map(|record| fs::read(record).unwrap());
    user.kiln(&["fork", "web"]);

    // The command was killed after the response of the process.
    for (record, content) in records.iter().zip(&before) {
        fs::write(record, content).unwrap();
    }
    let unfinished = json!({ "overlays": { "disk1": [path("web.overlay.1")] } });
    fs::write(path("images/vms/web/vm.json.fork"), unfinished.to_string()).unwrap();
    let child = path("kiln/web-1/vm.json");
    let mut vm: Value = serde_json::from_slice(&fs::read(&child).unwrap()).unwrap();
    vm["process"]["id"] = json!(0);
    vm["spec"]["disks"][1]["layers"] = json!([]);
    let unfinished = json!({ "child": vm, "overlays": { "disk1": [overlay] } });
    fs::write(format!("{child}.fork"), unfinished.to_string()).unwrap();
    fs::remove_file(&child).unwrap();
    fs::remove_dir_all(path("images/vms/web-1")).unwrap();

    let running = |name: &str| (name.to_owned(), "running".to_owned());
    assert_eq!(user.list(), [running("web"), running("web-1")]);
    wait_until_it_counts(&user, "web-1");
    // The guest has written to its new overlay, which the record does not name.
    user.wait_for_output("web", "COUNT 60\r\n");
    for (name, least) in [("web", 60), ("web-1", 20)] {
        kill(&user.inspect(name)["process"]["id"]);
        user.wait_for_state(name, "stopped");
        user.kiln(&["start", name]);
        wait_until("the guest finds its data", || {
            let output = user.kiln(&["logs", name]);
            let found = output.lines().rfind(|line| line.starts_with("FOUND"));
            let number = found.and_then(|line| line.trim_start_matches("FOUND ").parse().ok());
            number.is_some_and(|number: u32| number >= least)
        });
        let disk = user.inspect(name)["spec"]["disks"][1].take();
        assert_eq!(disk["layers"], json!([overlay]), "{name}");
    }
    for name in ["web", "web-1"] {
        user.kiln(&["rm", "--force", name]);
    }
    user.expect_no_vms();
}
