//! Tests of shared directories that are added to a running VM with a confined process.

use std::fs;

use kiln_lab_files::wait_until;
use serde_json::{Value, json};

use crate::shares::{directory, wait_for_rounds};
use crate::user::User;

/// The option for a VM that supports hotplug.
const HOTPLUG: &str = "--set=lifecycle.hotplug=true";

/// A guest script that mounts a shared directory as soon as it is there, writes a file in each
/// round, and unmounts the directory when the host creates a file in it.
const WRITE_UNTIL_REQUEST: &str = "busybox mount -t devtmpfs none /dev; echo READY; i=0; \
     while [ ! -e /mnt/leave ]; do i=$((i + 1)); \
     busybox mount -t virtiofs share0 /mnt 2>/dev/null; echo $i >/mnt/round; \
     busybox usleep 20000; done; busybox umount /mnt; echo LEFT; busybox sleep 1000";

/// A guest script that reads from a shared directory, and tries to write to it.
const READ: &str = "busybox mount -t devtmpfs none /dev; echo READY; \
     until busybox mount -t virtiofs share0 /mnt 2>/dev/null; do busybox usleep 20000; done; \
     busybox cat /mnt/greeting; echo wrong >/mnt/file || echo REFUSED; busybox sleep 1000";

/// Waits until the guest has printed this line. The kernel can print the script itself.
fn wait_for_line(user: &User, name: &str, line: &str) {
    wait_until(line, || {
        let log = user.kiln(&["logs", name]);
        log.lines().any(|other| other == line)
    });
}

/// Returns the tags of the shared directories of a VM.
fn tags(user: &User, name: &str) -> Vec<Value> {
    let vm = user.inspect(name);
    let shares = vm["spec"]["shares"].as_array();
    let shares = shares.into_iter().flatten();
    shares.map(|share| share["tag"].clone()).collect()
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_vm_gets_and_loses_a_shared_directory() {
    let user = User::new();
    let (shared, path) = directory(&user, "shared");
    let (_, other) = directory(&user, "other");
    let share = format!("--share={path}");
    let other = format!("--share={other}");
    let forkable = "--set=lifecycle.forkable=true";
    let run = ["run", "--detach", HOTPLUG, forkable];
    user.run_script(&run, "web", WRITE_UNTIL_REQUEST);
    wait_for_line(&user, "web", "READY");
    assert_eq!(user.kiln(&["device", "add", "web", &share]), "share0\n");
    wait_for_rounds(&shared);
    assert_eq!(tags(&user, "web"), ["share0"]);
    assert_eq!(user.inspect("web")["spec"]["shares"][0]["path"], path);

    // The VM has the directory after a restart too.
    user.kiln(&["stop", "--force", "web"]);
    user.kiln(&["start", "web"]);
    wait_for_rounds(&shared);

    // The child has a file server of its own, and can get further directories.
    assert_eq!(user.kiln(&["fork", "web"]), "web-1\n");
    user.kiln(&["rm", "--force", "web"]);
    wait_for_rounds(&shared);
    assert_eq!(user.kiln(&["device", "add", "web-1", &other]), "share1\n");
    assert_eq!(tags(&user, "web-1"), ["share0", "share1"]);

    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web-1", snapshot]);
    user.kiln(&["rm", "--force", "web-1"]);
    user.kiln(&["snapshot", "restore", snapshot]);
    wait_for_rounds(&shared);

    // The first directory keeps its device when the second one leaves.
    user.kiln(&["device", "rm", "web-1", "share1", "--timeout=60"]);
    wait_for_rounds(&shared);
    fs::write(shared.join("leave"), "").unwrap();
    wait_for_line(&user, "web-1", "LEFT");
    user.kiln(&["device", "rm", "web-1", "share0", "--timeout=60"]);
    assert_eq!(tags(&user, "web-1"), Vec::<Value>::new());
    assert!(shared.join("round").exists());
    user.kiln(&["stop", "--force", "web-1"]);
    let events = user.kiln(&["events", "--output=json", "web-1"]);
    let events = events.lines();
    let events = events.map(|line| serde_json::from_str::<Value>(line).unwrap());
    let removed = events.filter(|event| event["type"] == "share-removed");
    let removed: Vec<_> = removed.map(|event| event["share"].clone()).collect();
    assert_eq!(removed, [json!("share1"), json!("share0")]);
    user.kiln(&["rm", "--force", "web-1"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_read_only_directory_that_is_added_stays_unchanged() {
    let user = User::new();
    let (shared, path) = directory(&user, "shared");
    fs::write(shared.join("greeting"), "HELLO\n").unwrap();
    user.run_script(&["run", "--detach", HOTPLUG], "web", READ);
    wait_for_line(&user, "web", "READY");
    let share = format!("--share=path={path},read_only=true");
    assert_eq!(user.kiln(&["device", "add", "web", &share]), "share0\n");
    wait_for_line(&user, "web", "HELLO");
    wait_for_line(&user, "web", "REFUSED");
    assert!(!shared.join("file").exists());
    user.kiln(&["rm", "--force", "web"]);
}

#[test]
#[ignore = "needs a lab host"]
fn an_unusable_shared_directory_is_refused() {
    let user = User::new();
    let (_, path) = directory(&user, "shared");
    let share = format!("--share={path}");
    let script = "echo READY; busybox sleep 1000";
    user.run_script(&["run", "--detach"], "fixed", script);
    user.expect_failure(&["device", "add", "fixed", &share], 5, "KILN-E0312");
    user.kiln(&["rm", "--force", "fixed"]);

    user.run_script(&["run", "--detach", HOTPLUG], "web", script);
    wait_for_line(&user, "web", "READY");
    let missing = ["device", "add", "web", "--share=/nowhere"];
    user.expect_failure(&missing, 1, "KILN-E0418");
    // The file of a device is not a directory.
    let file = ["device", "add", "web", "--share=/dev/null"];
    user.expect_failure(&file, 1, "KILN-E0418");
    let unknown = ["device", "rm", "web", "share0"];
    user.expect_failure(&unknown, 4, "KILN-E0313");
    user.kiln(&["device", "add", "web", &share]);
    // The same request again would succeed.
    for tag in ["share0", "disk0"] {
        let share = format!("--share=tag={tag},path={path},read_only=true");
        let duplicate = ["device", "add", "web", &share];
        user.expect_failure(&duplicate, 5, "KILN-E0314");
    }
    assert_eq!(tags(&user, "web"), ["share0"]);
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}
