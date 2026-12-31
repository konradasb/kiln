//! Tests of `kiln device`: devices of a running VM.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use kiln_lab_files::{host_device, wait_until};
use nix::sched::{CloneFlags, unshare};
use serde_json::Value;

use crate::user::{HOTPLUG, User};

/// A guest script that reports the first word of the second disk and the network cards.
const REPORT: &str = "busybox mount -t devtmpfs none /dev; busybox mount -t sysfs none /sys; \
     while true; do echo DISK $(busybox head -c 5 /dev/vdb 2>&1) NET $(echo /sys/class/net/eth*); \
     busybox usleep 20000; done";

/// The report of a guest without such devices.
const NOTHING: &str = "DISK head: /dev/vdb: No such file or directory NET /sys/class/net/eth*";

/// Returns the IDs of the removable devices in a spec.
fn ids(spec: &Value) -> Vec<&str> {
    let devices = ["disks", "networks", "host_devices"].map(|kind| spec[kind].as_array());
    let devices = devices.into_iter().flatten().flatten();
    devices
        .map(|device| device["id"].as_str().unwrap())
        .collect()
}

/// Returns the reports of the guest since its first start.
fn reports(user: &User) -> Vec<String> {
    let log = user.kiln(&["logs", "web"]);
    let reports = log.lines().filter(|line| line.starts_with("DISK"));
    reports.map(str::to_owned).collect()
}

/// Waits until the last report of the guest is this one.
#[track_caller]
fn wait_for_report(user: &User, report: &str) {
    wait_until(report, || {
        reports(user).last().is_some_and(|last| last == report)
    });
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_vm_gets_and_loses_devices() {
    // This thread and its child processes have a private network namespace as their host.
    unshare(CloneFlags::CLONE_NEWNET).unwrap();
    let tap = ["tuntap", "add", "tap1", "mode", "tap"];
    assert!(Command::new("ip").args(tap).status().unwrap().success());
    let user = User::new();
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let mut image = b"FIRST".to_vec();
    image.resize(1 << 20, 0);
    fs::write(path("image"), image).unwrap();
    user.run_script(&["run", "--detach", HOTPLUG], "web", REPORT);
    wait_for_report(&user, NOTHING);

    let disk = format!(
        "--disk=path={},overlay={}",
        path("image"),
        path("web.overlay")
    );
    let add = ["device", "add", "web", &disk, "--net=tap1"];
    assert_eq!(user.kiln(&add), "disk1\nnet0\n");
    wait_for_report(&user, "DISK FIRST NET /sys/class/net/eth0");
    let mode = fs::metadata(path("web.overlay")).unwrap().permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);
    let spec = user.inspect("web")["spec"].take();
    assert_eq!(ids(&spec), ["disk0", "disk1", "net0"]);
    assert_eq!(spec["disks"][1]["overlay"], path("web.overlay"));
    let address = spec["networks"][0]["mac"].clone();
    assert!(address.is_string());

    // The VM has the devices after a restart too.
    user.kiln(&["stop", "--force", "web"]);
    let before = reports(&user).len();
    user.kiln(&["start", "web"]);
    assert_eq!(user.inspect("web")["spec"]["networks"][0]["mac"], address);
    // The log still contains the reports from before the restart. A guest that is still booting can
    // miss a removal request.
    wait_until("a report after the restart", || {
        reports(&user).len() > before
    });
    wait_for_report(&user, "DISK FIRST NET /sys/class/net/eth0");

    user.kiln(&["device", "rm", "web", "disk1", "net0", "--timeout=60"]);
    assert_eq!(ids(&user.inspect("web")["spec"]), ["disk0"]);
    wait_for_report(&user, NOTHING);
    let gone = ["device", "rm", "web", "disk1"];
    user.expect_failure(&gone, 4, "KILN-E0313");
    user.kiln(&["stop", "--force", "web"]);
    let events = user.kiln(&["events", "--output=json", "web"]);
    let events = events
        .lines()
        .map(|line| serde_json::from_str(line).unwrap());
    let events: Vec<Value> = events.collect();
    let removed = |event: &&Value| event["type"].as_str().unwrap().ends_with("-removed");
    let removed: Vec<_> = events.iter().filter(removed).collect();
    assert_eq!(removed.len(), 2, "{events:?}");
    user.kiln(&["start", "web"]);
    assert_eq!(ids(&user.inspect("web")["spec"]), ["disk0"]);
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

/// Uses the first device that is bound to `vfio-pci`, and passes without a check if the host has
/// none.
#[test]
#[ignore = "needs a lab host"]
fn a_running_vm_gets_and_loses_a_pci_device_of_the_host() {
    let Some(device) = host_device() else {
        eprintln!("skipped: no PCI device of this host is bound to vfio-pci");
        return;
    };
    let address = &device.address;
    let identity = fs::read_to_string(format!("/sys/bus/pci/devices/{address}/device")).unwrap();
    // The script prints the number of PCI devices with the identity of the device.
    let script = format!(
        "busybox mount -t sysfs none /sys; while true; do \
         echo DISK $(busybox grep -l {} /sys/bus/pci/devices/*/device | busybox wc -l); \
         busybox usleep 20000; done",
        identity.trim()
    );
    let user = User::new();
    user.run_script(&["run", "--detach", HOTPLUG], "web", &script);
    wait_for_report(&user, "DISK 0");
    let option = format!("--host-device={address}");
    let add = ["device", "add", "web", &option];
    assert_eq!(user.kiln(&add), "host0\n");
    wait_for_report(&user, "DISK 1");
    // The device belongs to the first VM now.
    user.run_script(&["run", "--detach", HOTPLUG], "other", &script);
    let refused = user.try_kiln(&["device", "add", "other", &option]);
    assert_eq!(refused.code, Some(1), "{refused:?}");
    let cause = "another process uses the device";
    assert!(
        refused.error.contains("KILN-E0428") && refused.error.contains(cause),
        "{refused:?}"
    );
    user.kiln(&["rm", "--force", "other"]);

    user.kiln(&["stop", "--force", "web"]);
    let before = reports(&user).len();
    user.kiln(&["start", "web"]);
    wait_until("a report after the restart", || {
        reports(&user).len() > before
    });
    wait_for_report(&user, "DISK 1");
    let snapshot = user.directory.join("snapshot");
    let save = ["snapshot", "create", "web", snapshot.to_str().unwrap()];
    user.expect_failure(&save, 1, "KILN-E0516");
    user.kiln(&["device", "rm", "web", "host0", "--timeout=60"]);
    assert_eq!(ids(&user.inspect("web")["spec"]), ["disk0"]);
    wait_for_report(&user, "DISK 0");
    user.kiln(&save);
    user.kiln(&["rm", "--force", "web"]);
    // The memory of a restored VM is loaded completely before the device can access it.
    user.kiln(&["snapshot", "restore", snapshot.to_str().unwrap()]);
    assert_eq!(user.kiln(&add), "host0\n");
    wait_for_report(&user, "DISK 1");
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_refused_device_leaves_no_files() {
    let user = User::new();
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    File::create(path("image"))
        .unwrap()
        .set_len(1 << 20)
        .unwrap();
    let disk = format!("--disk=path={},overlay={}", path("image"), path("overlay"));
    let add = ["device", "add", "web", &disk];
    user.run_script(&["run", "--detach"], "web", "busybox sleep 1000");
    user.expect_failure(&add, 5, "lifecycle.hotplug = true");
    assert!(!fs::exists(path("overlay")).unwrap());
    user.kiln(&["rm", "--force", "web"]);

    user.run_script(&["run", "--detach", HOTPLUG], "web", REPORT);
    wait_for_report(&user, NOTHING);
    let missing = format!("--disk={}", path("nothing"));
    user.expect_failure(&["device", "add", "web", &missing], 1, "KILN-E0401");
    let wrong = ["device", "add", "web", "--disk=/dev/null"];
    user.expect_failure(&wrong, 1, "KILN-E0402");
    let duplicate = format!("--disk=id=disk0,path={}", path("image"));
    user.expect_failure(&["device", "add", "web", &duplicate], 5, "KILN-E0314");
    user.kiln(&["device", "add", "web", &disk]);
    user.kiln(&["pause", "web"]);
    // A paused guest cannot release a device.
    let remove = ["device", "rm", "web", "disk1", "--timeout=0"];
    user.expect_failure(&remove, 10, "KILN-E0908");
    user.kiln(&["resume", "web"]);
    wait_until("the guest releases the disk", || {
        ids(&user.inspect("web")["spec"]) == ["disk0"]
    });

    // Without a process, nobody uses the new overlay.
    super::kill(&user.inspect("web")["process"]["id"]);
    user.wait_for_state("web", "stopped");
    fs::remove_file(path("overlay")).unwrap();
    user.expect_failure(&add, 5, "kiln start web");
    assert!(!fs::exists(path("overlay")).unwrap());
    user.kiln(&["rm", "--force", "web"]);
}
