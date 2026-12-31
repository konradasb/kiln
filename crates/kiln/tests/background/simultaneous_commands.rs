//! Tests of commands that change the same VM at the same time, and of commands that end between two
//! steps of a change.

use std::fs::{self, File};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Stdio};
use std::thread;
use std::time::Duration;

use kiln_lab_files::{end_of, wait_until};
use serde_json::Value;

use crate::interruptions::{SIGTERM, send};
use crate::kill;
use crate::user::{COUNT, FORKABLE, HOTPLUG, Outcome, User};

/// The number of attempts to interrupt a command, each at a later moment.
const ATTEMPTS: u32 = 40;

/// The time between the moments of two attempts.
const STEP: Duration = Duration::from_millis(2);

/// Starts a command without an output.
fn start(user: &User, arguments: &[&str]) -> Child {
    let mut command = user.command(arguments);
    let command = command.stdout(Stdio::null()).stderr(Stdio::null());
    command.spawn().unwrap()
}

/// Interrupts a command after some time, and returns whether the signal ended it.
fn interrupt(mut command: Child, attempt: u32) -> bool {
    thread::sleep(STEP * attempt);
    send("-TERM", &command);
    let status = end_of(&mut command).unwrap();
    assert!(
        status.success() || status.signal() == Some(SIGTERM),
        "{status}"
    );
    !status.success()
}

/// Returns the names of all directories of VMs, with or without a VM.
fn directories(user: &User) -> Vec<String> {
    let entries = fs::read_dir(user.directory.join("kiln")).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names.collect();
    names.sort_unstable();
    names
}

/// Returns the names of all VMs.
fn names(user: &User) -> Vec<String> {
    user.list().into_iter().map(|(name, _)| name).collect()
}

/// Checks that the recorded disks of a VM are those of its process.
fn expect_recorded_disks(user: &User, name: &str) {
    let path = user.directory.join("kiln").join(name).join("vm.json");
    let recorded: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let now = user.inspect(name);
    assert_eq!(recorded["spec"]["disks"], now["spec"]["disks"], "{name}");
}

#[test]
#[ignore = "needs a lab host"]
fn simultaneous_additions_choose_different_ids() {
    let user = User::new();
    user.run_script(&["run", "--detach", HOTPLUG], "web", COUNT);
    let images: Vec<_> = (0..4)
        .map(|number| user.directory.join(format!("image{number}")))
        .collect();
    let additions: Vec<_> = images
        .iter()
        .map(|image| {
            File::create(image).unwrap().set_len(1 << 20).unwrap();
            start(
                &user,
                &["device", "add", "web", "--disk", image.to_str().unwrap()],
            )
        })
        .collect();
    for mut addition in additions {
        assert!(end_of(&mut addition).unwrap().success());
    }
    let disks = user.inspect("web")["spec"]["disks"].clone();
    let mut ids: Vec<_> = disks.as_array().unwrap().iter().collect();
    ids.sort_by_key(|disk| disk["id"].to_string());
    let ids: Vec<_> = ids
        .iter()
        .map(|disk| disk["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["disk0", "disk1", "disk2", "disk3", "disk4"]);
    expect_recorded_disks(&user, "web");
}

#[test]
#[ignore = "needs a lab host"]
fn an_interrupted_creation_leaves_no_process_without_a_vm() {
    let user = User::new();
    fs::create_dir(user.directory.join("kiln")).unwrap();
    let mut interruptions = 0;
    for attempt in 0..ATTEMPTS {
        let mut creation = user.script_command(&["create"], "web", COUNT, &[]);
        let creation = creation.stdout(Stdio::null()).spawn().unwrap();
        interruptions += u32::from(interrupt(creation, attempt));
        // The VM exists completely, or its name is free.
        assert_eq!(directories(&user), names(&user), "{attempt}");
        user.try_kiln(&["rm", "--force", "web"]);
        user.expect_no_vms();
    }
    assert!(interruptions > 0);
}

#[test]
#[ignore = "needs a lab host"]
fn an_interrupted_run_prints_the_name_or_leaves_no_vm() {
    let user = User::new();
    fs::create_dir(user.directory.join("kiln")).unwrap();
    let output = user.directory.join("name");
    let mut interruptions = 0;
    for attempt in 0..ATTEMPTS {
        let mut run = user.script_command(&["run", "--detach"], "web", COUNT, &[]);
        let run = run.stdout(File::create(&output).unwrap()).spawn().unwrap();
        interruptions += u32::from(interrupt(run, attempt));
        let printed = fs::read_to_string(&output).unwrap();
        let printed: Vec<_> = printed.lines().collect();
        assert_eq!(names(&user), printed, "{attempt}");
        assert_eq!(directories(&user), printed, "{attempt}");
        user.try_kiln(&["rm", "--force", "web"]);
    }
    assert!(interruptions > 0);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn an_interrupted_start_of_a_server_leaves_no_process() {
    let user = User::new();
    fs::create_dir(user.directory.join("kiln")).unwrap();
    let mut interruptions = 0;
    for attempt in 0..ATTEMPTS {
        let serve = start(&user, &["serve", "--detach", "--name=web"]);
        if interrupt(serve, attempt) {
            interruptions += 1;
            assert!(directories(&user).is_empty(), "{attempt}");
        } else {
            user.kiln(&["rm", "web"]);
        }
    }
    assert!(interruptions > 0);
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_starts_again_after_an_interrupted_start() {
    let user = User::new();
    user.run_script(&["create"], "web", COUNT);
    let mut interruptions = 0;
    for attempt in 0..ATTEMPTS {
        user.kiln(&["stop", "--force", "web"]);
        interruptions += u32::from(interrupt(start(&user, &["start", "web"]), attempt));
        user.kiln(&["start", "web"]);
        assert_eq!(user.inspect("web")["state"], "running", "{attempt}");
    }
    assert!(interruptions > 0);
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

/// Replaces the process of a VM by one that has not received the VM, as if `kiln start` had been
/// killed.
fn replace_process(user: &User) -> Child {
    let process = user.inspect("web")["process"]["id"].take();
    kill(&process);
    let directory = user.directory.join("kiln/web");
    let lock = File::options().append(true).open(directory.join("lock"));
    let lock = lock.unwrap();
    wait_until("the end of the process", || lock.try_lock().is_ok());
    let socket = directory.join("api.sock");
    let mut serve = user.command(&["serve", "--socket", socket.to_str().unwrap()]);
    let process = serve.stdin(lock).spawn().unwrap();
    wait_until("the process listens", || {
        std::os::unix::net::UnixStream::connect(&socket).is_ok()
    });
    process
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_whose_start_was_killed_can_be_started_and_removed() {
    let user = User::new();
    user.run_script(&["create"], "web", COUNT);
    let mut unused = replace_process(&user);
    assert_eq!(user.inspect("web")["state"], "stopped");
    user.kiln(&["start", "web"]);
    end_of(&mut unused).unwrap();
    assert_eq!(user.inspect("web")["state"], "running");

    let mut unused = replace_process(&user);
    user.kiln(&["rm", "web"]);
    end_of(&mut unused).unwrap();
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn an_interrupted_fork_leaves_only_recorded_children() {
    let user = User::new();
    let disk = user.directory.join("disk");
    File::create(&disk).unwrap().set_len(1 << 20).unwrap();
    let overlay = user.directory.join("web.overlay");
    let disk = format!(
        "--disk=path={},overlay={}",
        disk.display(),
        overlay.display()
    );
    user.run_script_with(&["run", "--detach", FORKABLE], "web", COUNT, &[&disk]);
    user.wait_for_output("web", "COUNT 3\r\n");
    let mut interruptions = 0;
    for attempt in 0..ATTEMPTS {
        // Several requests are necessary, for which the VM is paused.
        let fork = start(&user, &["fork", "--count=40", "web"]);
        interruptions += u32::from(interrupt(fork, attempt));
        assert_eq!(directories(&user), names(&user), "{attempt}");
        assert_eq!(user.inspect("web")["state"], "running", "{attempt}");
        expect_recorded_disks(&user, "web");
        let children = names(&user);
        let children = children.iter().filter(|name| *name != "web");
        let children: Vec<_> = children.map(String::as_str).collect();
        if !children.is_empty() {
            user.kiln(&[&["rm", "--force"], &children[..]].concat());
        }
    }
    assert!(interruptions > 0);
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

/// Runs the same command several times at once.
fn run_at_once(user: &User, arguments: &[&str]) -> Vec<Outcome> {
    thread::scope(|scope| {
        let run = || user.try_kiln(arguments);
        let commands: Vec<_> = (0..4).map(|_| scope.spawn(run)).collect();
        let outcomes = commands.into_iter().map(|command| command.join().unwrap());
        outcomes.collect()
    })
}

#[test]
#[ignore = "needs a lab host"]
fn several_commands_start_and_remove_the_same_vm() {
    let user = User::new();
    for _ in 0..10 {
        user.run_script(&["create"], "web", COUNT);
        user.kiln(&["stop", "--force", "web"]);
        for outcome in run_at_once(&user, &["start", "web"]) {
            assert_eq!(outcome.code, Some(0), "{outcome:?}");
        }
        assert_eq!(user.inspect("web")["state"], "running");
        for outcome in run_at_once(&user, &["rm", "--force", "web"]) {
            // A later command does not find the VM.
            assert!(matches!(outcome.code, Some(0 | 4)), "{outcome:?}");
        }
        user.expect_no_vms();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn simultaneous_forks_record_all_layers() {
    let user = User::new();
    let disk = user.directory.join("disk");
    File::create(&disk).unwrap().set_len(1 << 20).unwrap();
    let overlay = user.directory.join("web.overlay");
    let disk = format!(
        "--disk=path={},overlay={}",
        disk.display(),
        overlay.display()
    );
    // Without new data between two forks, the second one adds no layer.
    let script = "busybox mount -t devtmpfs none /dev; i=0; while true; do \
        echo $i | busybox dd of=/dev/vdb bs=512 conv=sync oflag=direct 2>/dev/null; \
        echo COUNT $i; i=$((i + 1)); done";
    user.run_script_with(&["run", "--detach", FORKABLE], "web", script, &[&disk]);
    user.wait_for_output("web", "COUNT 3\r\n");
    for outcome in run_at_once(&user, &["fork", "web"]) {
        assert_eq!(outcome.code, Some(0), "{outcome:?}");
    }
    let names = names(&user);
    assert_eq!(names, ["web", "web-1", "web-2", "web-3", "web-4"]);
    for name in &names {
        expect_recorded_disks(&user, name);
    }
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    user.kiln(&[&["rm", "--force"], &names[..]].concat());
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_failed_removal_does_not_affect_the_others() {
    let user = User::new();
    user.run_script(&["create"], "web", COUNT);
    // The data of a VM whose record belongs to another runtime directory.
    let other = User::new();
    let mut create = other.script_command(&["create"], "db", COUNT, &[]);
    let create = create.env("KILN_IMAGES", user.directory.join("images"));
    assert!(
        end_of(&mut create.stdout(Stdio::null()).spawn().unwrap())
            .unwrap()
            .success()
    );
    let outcome = user.try_kiln(&["rm", "db", "web"]);
    assert_eq!(outcome.code, Some(5), "{outcome:?}");
    assert!(
        outcome.error.contains("another runtime directory"),
        "{outcome:?}"
    );
    user.expect_no_vms();
}
