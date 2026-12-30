//! Tests of snapshots of jailed VMs, and of their restore in another jail.

use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{PermissionsExt, chown};
use std::path::Path;

use kiln_lab_files::wait_until;
use kiln_sdk::spec::SpecOverrides;
use kiln_sdk::{Client, CreateVm, SnapshotOptions};
use kiln_test_files::{TestDirectory, unused_path};
use serde_json::json;

use super::{GROUP, Jailed, Root, USER, ask, request};

/// The jailed process has no access to either path.
#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_of_a_jailed_vm_uses_files_of_the_client() {
    let root = Root::new();
    let snapshot = unused_path("jailed-snapshot");
    let jailed = Jailed::start(&root, &mut root.jail());
    // The guest must still run at the end of the snapshot, also on a slow host.
    let body = request("busybox sleep 5").to_string();
    let vm = ask(&root.api(), "POST", "/v1/vms", &body);
    assert_eq!(vm["state"], "running", "{vm}");
    let saved =
        Client::new(root.api()).create_snapshot("web", &snapshot, &SnapshotOptions::default());
    drop(jailed);
    let other = Root::new();
    if saved.is_ok() {
        fs::rename(&snapshot, other.0.join("snapshot")).unwrap();
    }
    saved.unwrap();
    restore_from_outside(&other.0.join("snapshot"));
    let directory = other.0.join("snapshot");
    for path in [
        &directory,
        &directory.join("state"),
        &directory.join("memory"),
    ] {
        chown(path, Some(USER), Some(GROUP)).unwrap();
    }
    let _jailed = Jailed::start(&other, &mut other.jail());
    let request = json!({ "snapshot": { "path": "/snapshot" }, "start": true });
    let vm = ask(&other.api(), "POST", "/v1/vms", &request.to_string());
    assert_eq!(vm["state"], "running", "{vm}");
    // The process reads its own page table for this, from the process file system of the jail.
    let client = Client::new(other.api());
    client.record_working_set("web", &directory).unwrap();
    assert!(directory.join("working-set").exists());
    wait_until("the guest powers off", || {
        ask(&other.api(), "GET", "/v1/vms/web", "")["state"] == "stopped"
    });
}

/// Restores a snapshot in a jail that does not contain it. The jailed user may read its files, but
/// cannot reach the directory by its path.
fn restore_from_outside(snapshot: &Path) {
    let private = TestDirectory::new("private");
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    let copy = private.join("snapshot");
    fs::create_dir(&copy).unwrap();
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o755)).unwrap();
    for name in ["state", "memory"] {
        fs::copy(snapshot.join(name), copy.join(name)).unwrap();
        fs::set_permissions(copy.join(name), fs::Permissions::from_mode(0o444)).unwrap();
    }
    let root = Root::new();
    let _jailed = Jailed::start(&root, &mut root.jail());
    let directory = File::open(&copy).unwrap();
    let path = format!("/dev/fd/{}", directory.as_raw_fd());
    let client = Client::new(root.api());
    let vm = client.create(&CreateVm::from_snapshot(path, SpecOverrides::default()).started());
    drop(private);
    vm.unwrap();
    wait_until("the guest powers off", || {
        ask(&root.api(), "GET", "/v1/vms/web", "")["state"] == "stopped"
    });
}
