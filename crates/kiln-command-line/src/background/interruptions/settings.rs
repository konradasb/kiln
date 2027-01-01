//! Tests of new devices and settings whose command is killed.

use std::fs;
use std::path::Path;

use kiln_spec::{DiskSpec, VmSpec};
use serde_json::{Value, json};

use super::{Interrupted, run_command};
use crate::background::kill_points::KillPoint;

/// Returns the spec of a VM whose network can change, and which can get a new disk.
fn spec(_files: &Path) -> Value {
    json!({
        "disks": [{ "path": "/disk", "read_only": true }],
        "networks": [{ "backend": "user", "reach": ["internet"] }],
        "lifecycle": { "hotplug": true },
    })
}

#[test]
#[ignore = "is the command of the other tests"]
fn the_killed_addition() {
    run_command(|vm, files| {
        let mut disk = DiskSpec::new(files.join("new.img"));
        disk.read_only = true;
        let new = VmSpec {
            disks: vec![disk],
            ..VmSpec::default()
        };
        vm.add_devices(new, &mut |_| ()).unwrap();
    });
}

#[test]
#[ignore = "is the command of the other tests"]
fn the_killed_update() {
    run_command(|vm, _| {
        let update = json!({ "networks": { "net0": { "reach": ["dns"] } } });
        vm.update(&serde_json::from_value(update).unwrap()).unwrap();
    });
}

#[test]
fn a_new_disk_exists_after_the_next_start() {
    for (point, is_present) in [
        (KillPoint::DeviceRecorded, false),
        (KillPoint::DeviceAdded, true),
    ] {
        let interrupted = Interrupted::start(spec);
        fs::write(interrupted.files.join("new.img"), [0; 512]).unwrap();
        let interrupted = interrupted.kill(point, "settings", "the_killed_addition");
        // The process of the VM decides, as long as it exists.
        let disks = interrupted.recorded_spec("web").disks;
        let added = disks.iter().any(|disk| disk.id.as_deref() == Some("disk1"));
        assert_eq!(added, is_present, "{point:?}");

        interrupted.restart();
        // A device whose request was not sent belongs to the next start.
        let disks = interrupted.recorded_spec("web").disks;
        assert_eq!(disks.len(), 2, "{point:?}");
        assert_eq!(disks[1].path, interrupted.files.join("new.img"));
    }
}

#[test]
fn a_network_that_was_taken_away_does_not_return() {
    for point in [KillPoint::UpdateRecorded, KillPoint::Updated] {
        let interrupted = Interrupted::start(spec);
        let interrupted = interrupted.kill(point, "settings", "the_killed_update");
        interrupted.restart();
        let networks = interrupted.recorded_spec("web").networks;
        let reach = serde_json::to_value(&networks[0].reach).unwrap();
        assert_eq!(reach, json!(["dns"]), "{point:?}");
    }
}
