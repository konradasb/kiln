//! Restores of VMs with disks from files that the client opens outside the jail.

use std::fs::{self, File, Permissions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{PermissionsExt, chown};
use std::path::{Path, PathBuf};
use std::{env, process};

use kiln_lab_files::lab_root_disk;
use kiln_sdk::spec::SpecOverrides;
use kiln_sdk::{Client, CreateVm, SnapshotDisks, SnapshotOptions};
use serde_json::{Value, json};

use super::{GROUP, Jailed, Root, USER, ask, request, wait_until};

/// Writes to the second disk, unless it already has the data, and waits for a restore. Then copies
/// the data from the disk itself to another block. The kernel reports the restore in its log, which
/// also contains this script. The brackets exclude the script from the matches.
const SCRIPT: &str = "busybox mount -t proc proc /proc; \
                      busybox grep -q first /dev/vdb || { \
                        echo first | busybox dd of=/dev/vdb bs=4096 conv=sync,fsync; \
                        until busybox dmesg | busybox grep -q 'virtual machine [f]ork'; do \
                          busybox usleep 20000; \
                        done; \
                      }; \
                      echo 3 > /proc/sys/vm/drop_caches; \
                      busybox dd if=/dev/vdb of=/dev/vdb bs=4096 count=1 seek=8 conv=fsync";

/// A directory whose files the jailed user may use, but cannot reach by their paths.
struct Private(PathBuf);

impl Private {
    fn new(name: &str) -> Self {
        let path = env::temp_dir().join(format!("kiln-private-{name}-{}", process::id()));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Creates an empty overlay that belongs to the jailed user.
    fn new_overlay(&self, name: &str) -> PathBuf {
        File::create(self.at(name)).unwrap();
        chown(self.at(name), Some(USER), Some(GROUP)).unwrap();
        self.at(name)
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

/// Returns whether a file contains the data of the guest.
fn has_data(path: &Path) -> bool {
    let content = fs::read(path).unwrap();
    content.windows(6).any(|part| part == b"first\n")
}

/// Returns the path that refers to an open file.
fn passed(file: &File) -> String {
    format!("/dev/fd/{}", file.as_raw_fd())
}

/// Opens a file for reading and writing.
fn writable(path: &Path) -> File {
    let mut options = File::options();
    options.read(true).write(true).open(path).unwrap()
}

/// Creates a VM in a new jail, and waits until its guest has powered off.
fn run_in_jail(request: &CreateVm) {
    let root = Root::new();
    let _jailed = Jailed::start(&root, &mut root.jail());
    let vm = Client::new(root.api()).create(request);
    vm.unwrap();
    wait_until("the guest powers off", || {
        ask(&root.api(), "GET", "/v1/vms/web", "")["state"] == "stopped"
    });
}

/// Saves a jailed VM whose second disk has an overlay.
fn save(private: &Private, snapshot: &Path) -> Value {
    let root = Root::new();
    let overlay = root.0.join("overlay");
    for name in ["data", "overlay"] {
        File::create(root.0.join(name)).unwrap();
    }
    File::create(private.at("data"))
        .unwrap()
        .set_len(1 << 20)
        .unwrap();
    fs::copy(private.at("data"), root.0.join("data")).unwrap();
    chown(&overlay, Some(USER), Some(GROUP)).unwrap();
    let _jailed = Jailed::start(&root, &mut root.jail());
    let mut request = request(SCRIPT);
    let disk = json!({ "path": "/data", "overlay": "/overlay" });
    request["spec"]["disks"].as_array_mut().unwrap().push(disk);
    let vm = ask(&root.api(), "POST", "/v1/vms", &request.to_string());
    assert_eq!(vm["state"], "running", "{vm}");
    wait_until("the guest writes", || has_data(&overlay));
    let options = SnapshotOptions {
        disks: SnapshotDisks::WithOverlay,
        ..SnapshotOptions::default()
    };
    let client = Client::new(root.api());
    client.create_snapshot("web", snapshot, &options).unwrap();
    // The jailed user reads the files of the snapshot, but cannot change them.
    fs::set_permissions(snapshot, Permissions::from_mode(0o755)).unwrap();
    for file in fs::read_dir(snapshot).unwrap() {
        fs::set_permissions(file.unwrap().path(), Permissions::from_mode(0o444)).unwrap();
    }
    request["spec"].take()
}

#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_with_a_disk_is_restored_from_passed_files() {
    let private = Private::new("disks");
    let snapshot = private.at("snapshot");
    let mut spec = save(&private, &snapshot);
    let directory = File::open(&snapshot).unwrap();
    let root_disk = File::open(lab_root_disk()).unwrap();
    let data = File::open(private.at("data")).unwrap();
    let new = private.new_overlay("new");
    let overlay = writable(&new);
    fs::create_dir(private.at("temporary")).unwrap();
    chown(private.at("temporary"), Some(USER), Some(GROUP)).unwrap();
    let temporary = File::open(private.at("temporary")).unwrap();
    for (field, file) in [("overlay", &overlay), ("temporary_overlay", &temporary)] {
        let overrides = json!({ "disks": {
            "disk0": { "path": passed(&root_disk) },
            "disk1": { "path": passed(&data), field: passed(file) },
        } });
        let overrides = SpecOverrides::from_value(overrides).unwrap();
        run_in_jail(&CreateVm::from_snapshot(passed(&directory), overrides).started());
    }
    // The restored guest has read the data from the layer in the snapshot.
    assert!(has_data(&new));

    // The files of the snapshot are layers of a new VM, as a file and in the directory.
    let name = "disk-disk1";
    let layer = File::open(snapshot.join(name)).unwrap();
    for (number, path) in [passed(&layer), format!("{}/{name}", passed(&directory))]
        .into_iter()
        .enumerate()
    {
        let overlay = writable(&private.new_overlay(&format!("layered-{number}")));
        spec["disks"][1] = json!({
            "path": passed(&data), "overlay": passed(&overlay), "layers": [path],
        });
        let spec = serde_json::from_value(spec.clone()).unwrap();
        run_in_jail(&CreateVm::new(spec).started());
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_is_restored_from_files_that_only_the_client_can_open() {
    let private = Private::new("single-files");
    let snapshot = private.at("snapshot");
    save(&private, &snapshot);
    let entries = fs::read_dir(&snapshot).unwrap().map(Result::unwrap);
    let files: Vec<_> = entries
        .map(|entry| {
            fs::set_permissions(entry.path(), Permissions::from_mode(0o600)).unwrap();
            (entry.path(), File::open(entry.path()).unwrap())
        })
        .collect();
    let root_disk = File::open(lab_root_disk()).unwrap();
    let data = File::open(private.at("data")).unwrap();
    let new = private.new_overlay("new");
    let overlay = writable(&new);
    let overrides = json!({ "disks": {
        "disk0": { "path": passed(&root_disk) },
        "disk1": { "path": passed(&data), "overlay": passed(&overlay) },
    } });
    let overrides = SpecOverrides::from_value(overrides).unwrap();
    let paths = files
        .iter()
        .map(|(path, file)| (path.clone(), passed(file).into()));
    let request = CreateVm::from_snapshot(&snapshot, overrides);
    run_in_jail(&request.with_snapshot_files(paths.collect()).started());
    assert!(has_data(&new));
}

#[test]
#[ignore = "needs a lab host"]
fn an_inaccessible_passed_overlay_is_refused_with_a_fix() {
    let private = Private::new("overlay");
    let snapshot = private.at("snapshot");
    save(&private, &snapshot);
    let directory = File::open(&snapshot).unwrap();
    let data = File::open(private.at("data")).unwrap();
    // The overlay belongs to root.
    File::create(private.at("of-root")).unwrap();
    fs::set_permissions(private.at("of-root"), Permissions::from_mode(0o600)).unwrap();
    let overlay = writable(&private.at("of-root"));
    let overrides = json!({ "disks": {
        "disk1": { "path": passed(&data), "overlay": passed(&overlay) },
    } });
    let overrides = SpecOverrides::from_value(overrides).unwrap();
    let root = Root::new();
    let _jailed = Jailed::start(&root, &mut root.jail());
    let request = CreateVm::from_snapshot(passed(&directory), overrides);
    let error = Client::new(root.api()).create(&request).unwrap_err();
    let kiln_sdk::Error::Problem(problem) = error else {
        panic!("not an answer of the VM process: {error}");
    };
    assert!(problem.detail.contains("disk1"), "{problem:?}");
    let fix = problem.fix.as_deref().unwrap_or_default();
    assert!(fix.contains("owner"), "{problem:?}");
}
