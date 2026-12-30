//! Tests of pmem devices that are added to a running VM with a confined process.

use std::fs;
use std::path::PathBuf;

use kiln_lab_files::wait_until;
use serde_json::{Value, json};

use crate::user::User;

/// The option for a VM that supports hotplug.
const HOTPLUG: &str = "--set=lifecycle.hotplug=true";

/// The size of the images. It is valid for a writable image too.
const SIZE: usize = 2 << 20;

/// A guest script that prints the first line of each of its pmem devices, whenever they change. The
/// kernel command line contains the script between double quotes.
const REPORT_DEVICES: &str = "busybox mount -t devtmpfs none /dev; echo READY; before=none; \
     while :; do now=; for device in /dev/pmem*; do \
     [ -b $device ] && now=$now+$(busybox head -n 1 $device); done; \
     [ x$now = x$before ] || echo DEVICES$now; before=$now; busybox usleep 20000; done";

/// A guest script that writes to the first pmem device as soon as it is there.
const WRITE: &str = "busybox mount -t devtmpfs none /dev; echo READY; \
     while [ ! -b /dev/pmem0 ]; do busybox usleep 20000; done; \
     echo written | busybox dd of=/dev/pmem0 bs=4096 conv=sync,fsync 2>/dev/null; \
     echo LEFT; busybox sleep 1000";

/// Creates an image with this first line, and returns its path.
fn image(user: &User, line: &str) -> (PathBuf, String) {
    let path = user.directory.join(line);
    let mut content = format!("{line}\n").into_bytes();
    content.resize(SIZE, 0);
    fs::write(&path, content).unwrap();
    let text = path.to_str().unwrap().to_owned();
    (path, text)
}

/// Waits until the guest has printed this line. The kernel can print the script itself.
fn wait_for_line(user: &User, name: &str, line: &str) {
    wait_until(line, || {
        let log = user.kiln(&["logs", name]);
        log.lines().any(|other| other == line)
    });
}

/// Returns the first lines of the images in each report of the guest.
fn reports(user: &User, name: &str) -> Vec<String> {
    let log = user.kiln(&["logs", name]);
    let reports = log.lines().filter_map(|line| line.strip_prefix("DEVICES"));
    reports
        .map(|images| images.replace('+', " ").trim().to_owned())
        .collect()
}

/// Waits until the last report of the guest has these images.
fn wait_for_images(user: &User, name: &str, images: &str) {
    wait_until(images, || {
        reports(user, name)
            .last()
            .is_some_and(|last| last == images)
    });
}

/// Returns the IDs of the pmem devices of a VM.
fn ids(user: &User, name: &str) -> Vec<Value> {
    let vm = user.inspect(name);
    let devices = vm["spec"]["pmem"].as_array();
    let devices = devices.into_iter().flatten();
    devices.map(|device| device["id"].clone()).collect()
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_vm_gets_and_loses_a_pmem_device() {
    let user = User::new();
    let (_, first) = image(&user, "first");
    let (_, second) = image(&user, "second");
    let option = |path: &str| format!("--pmem=path={path},read_only=true");
    let forkable = "--set=lifecycle.forkable=true";
    let run = ["run", "--detach", HOTPLUG, forkable];
    user.run_script(&run, "web", REPORT_DEVICES);
    wait_for_images(&user, "web", "");
    let add = ["device", "add", "web", &option(&first)];
    assert_eq!(user.kiln(&add), "pmem0\n");
    wait_for_images(&user, "web", "first");
    assert_eq!(ids(&user, "web"), ["pmem0"]);
    assert_eq!(user.inspect("web")["spec"]["pmem"][0]["path"], first);

    // The VM has the device after a restart too.
    user.kiln(&["stop", "--force", "web"]);
    let before = reports(&user, "web").len();
    user.kiln(&["start", "web"]);
    // The log still contains the reports from before the restart.
    wait_until("a report after the restart", || {
        reports(&user, "web").len() > before
    });
    wait_for_images(&user, "web", "first");

    // The child has the device, and can get further ones.
    assert_eq!(user.kiln(&["fork", "web"]), "web-1\n");
    user.kiln(&["rm", "--force", "web"]);
    let add = ["device", "add", "web-1", &option(&second)];
    assert_eq!(user.kiln(&add), "pmem1\n");
    wait_for_images(&user, "web-1", "first second");
    user.kiln(&["device", "rm", "web-1", "pmem0", "--timeout=60"]);
    wait_for_images(&user, "web-1", "second");

    // The image keeps its address, although nothing is before it any more.
    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web-1", snapshot]);
    user.kiln(&["rm", "--force", "web-1"]);
    user.kiln(&["snapshot", "restore", snapshot]);
    let add = ["device", "add", "web-1", &option(&first)];
    assert_eq!(user.kiln(&add), "pmem0\n");
    wait_until("both images", || {
        let reports = reports(&user, "web-1");
        let last = reports.last().map(String::as_str);
        matches!(last, Some("first second" | "second first"))
    });
    for id in ["pmem1", "pmem0"] {
        user.kiln(&["device", "rm", "web-1", id, "--timeout=60"]);
    }
    wait_for_images(&user, "web-1", "");
    assert_eq!(ids(&user, "web-1"), Vec::<Value>::new());
    user.kiln(&["stop", "--force", "web-1"]);
    let events = user.kiln(&["events", "--output=json", "web-1"]);
    let events = events.lines();
    let events = events.map(|line| serde_json::from_str::<Value>(line).unwrap());
    let removed = events.filter(|event| event["type"] == "pmem-removed");
    let removed: Vec<_> = removed.map(|event| event["pmem"].clone()).collect();
    assert!(removed.ends_with(&[json!("pmem1"), json!("pmem0")]));
    user.kiln(&["rm", "--force", "web-1"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_removed_image_has_the_writes_of_the_guest_and_is_unlocked() {
    let user = User::new();
    let (path, text) = image(&user, "data");
    let option = format!("--pmem={text}");
    user.run_script(&["run", "--detach", HOTPLUG], "web", WRITE);
    wait_for_line(&user, "web", "READY");
    assert_eq!(user.kiln(&["device", "add", "web", &option]), "pmem0\n");
    wait_for_line(&user, "web", "LEFT");
    let script = "echo READY; busybox sleep 1000";
    user.run_script(&["run", "--detach", HOTPLUG], "other", script);
    wait_for_line(&user, "other", "READY");
    let add = ["device", "add", "other", &option];
    user.expect_failure(&add, 1, "KILN-E0403");
    user.kiln(&["device", "rm", "web", "pmem0", "--timeout=60"]);
    assert!(fs::read(&path).unwrap().starts_with(b"written\n"));
    assert_eq!(user.kiln(&add), "pmem0\n");
    user.kiln(&["rm", "--force", "web", "other"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn an_unusable_pmem_device_is_refused() {
    let user = User::new();
    let (_, path) = image(&user, "data");
    let option = format!("--pmem={path}");
    let script = "echo READY; busybox sleep 1000";
    user.run_script(&["run", "--detach"], "fixed", script);
    user.expect_failure(&["device", "add", "fixed", &option], 5, "KILN-E0312");
    user.kiln(&["rm", "--force", "fixed"]);

    user.run_script(&["run", "--detach", HOTPLUG], "web", script);
    wait_for_line(&user, "web", "READY");
    let missing = ["device", "add", "web", "--pmem=/nowhere"];
    user.expect_failure(&missing, 1, "KILN-E0401");
    let unknown = ["device", "rm", "web", "pmem0"];
    user.expect_failure(&unknown, 4, "KILN-E0313");
    user.kiln(&["device", "add", "web", &option]);
    // The same request again would succeed.
    for id in ["pmem0", "disk0"] {
        let option = format!("--pmem=id={id},path={path},read_only=true");
        let duplicate = ["device", "add", "web", &option];
        user.expect_failure(&duplicate, 5, "KILN-E0314");
    }
    assert_eq!(ids(&user, "web"), ["pmem0"]);
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}
