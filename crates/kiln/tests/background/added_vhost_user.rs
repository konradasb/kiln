//! Tests of vhost-user devices that are added to a running VM with a confined process. The back
//! end is a thread of the test.

use std::path::Path;
use std::sync::{Arc, Mutex};

use kiln_lab_files::wait_until;
use kiln_vhost_user::{Service, TestBackEnd};
use serde_json::{Value, json};

use crate::user::User;

/// The options for a VM that supports the hotplug of vhost-user devices.
const HOTPLUG: [&str; 2] = ["--set=lifecycle.hotplug=true", "--set=memory.shared=true"];

/// Version 1, indirect descriptors and event indexes, the flush command of disks, and
/// `VHOST_USER_F_PROTOCOL_FEATURES`.
const FEATURES: u64 = 1 << 32 | 1 << 28 | 1 << 29 | 1 << 9 | 1 << 30;

/// A guest script that prints the first line of each disk except the first one, whenever they
/// change. The kernel command line contains the script between double quotes.
const REPORT_DISKS: &str = "busybox mount -t devtmpfs none /dev; echo READY; before=none; \
     while :; do now=; for disk in /dev/vd[b-z]; do \
     [ -b $disk ] && now=$now+$(busybox head -n 1 $disk); done; \
     [ x$now = x$before ] || echo DISKS$now; before=$now; busybox usleep 20000; done";

/// Starts a back end for a disk with this first line.
fn back_end(socket: &Path, line: &str) -> TestBackEnd {
    let mut content = format!("{line}\n").into_bytes();
    content.resize(1 << 20, 0);
    let service = Service::Disk(Arc::new(Mutex::new(content)));
    TestBackEnd::start(socket, service, FEATURES)
}

/// Waits until the last report of the guest contains these disks.
fn wait_for_disks(user: &User, disks: &str) {
    wait_until(disks, || {
        let log = user.kiln(&["logs", "web"]);
        let mut reports = log.lines().filter_map(|line| line.strip_prefix("DISKS"));
        reports.next_back().is_some_and(|last| last.trim() == disks)
    });
}

/// Returns the IDs of the vhost-user devices of the VM.
fn ids(user: &User) -> Vec<Value> {
    let vm = user.inspect("web");
    let devices = vm["spec"]["vhost_user"].as_array();
    let devices = devices.into_iter().flatten();
    devices.map(|device| device["id"].clone()).collect()
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_vm_gets_and_loses_a_vhost_user_device() {
    let user = User::new();
    let socket = user.directory.join("disk.sock");
    let first = back_end(&socket, "first");
    let run = [&["run", "--detach"], &HOTPLUG[..]].concat();
    user.run_script(&run, "web", REPORT_DISKS);
    wait_for_disks(&user, "");
    let option = format!("--vhost-user=type=block,socket={}", socket.display());
    let add = ["device", "add", "web", &option];
    assert_eq!(user.kiln(&add), "vhost0\n");
    wait_for_disks(&user, "+first");
    assert_eq!(ids(&user), ["vhost0"]);

    // The VM has the device after a restart too.
    user.kiln(&["stop", "--force", "web"]);
    drop(first);
    let second = back_end(&socket, "second");
    user.kiln(&["start", "web"]);
    wait_for_disks(&user, "+second");
    user.kiln(&["device", "rm", "web", "vhost0", "--timeout=60"]);
    wait_for_disks(&user, "");
    assert_eq!(ids(&user), Vec::<Value>::new());
    user.kiln(&["stop", "--force", "web"]);
    let events = user.kiln(&["events", "--output=json", "web"]);
    let events = events.lines();
    let mut events = events.map(|line| serde_json::from_str::<Value>(line).unwrap());
    assert!(events.any(|event| {
        event["type"] == "vhost-user-removed" && event["vhost_user"] == json!("vhost0")
    }));
    drop(second);
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn an_unusable_vhost_user_device_is_refused() {
    let user = User::new();
    let socket = user.directory.join("disk.sock");
    let option = format!("--vhost-user=type=block,socket={}", socket.display());
    let add = ["device", "add", "web", &option];
    let script = "echo READY; busybox sleep 1000";
    let run = [&["run", "--detach"], &HOTPLUG[..]].concat();
    user.run_script(&run, "web", script);
    user.expect_failure(&add, 1, "KILN-E0421");
    let _back_end = back_end(&socket, "data");
    user.kiln(&["rm", "--force", "web"]);

    user.run_script(&["run", "--detach", HOTPLUG[0]], "web", script);
    user.expect_failure(&add, 5, "memory.shared = true");
    assert_eq!(ids(&user), Vec::<Value>::new());
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}
