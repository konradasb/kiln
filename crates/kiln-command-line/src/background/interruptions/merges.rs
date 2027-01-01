//! Tests of merges of disk layers whose command is killed.

use std::fs;
use std::path::{Path, PathBuf};

use kiln_spec::DiskSpec;
use serde_json::{Value, json};

use super::{Interrupted, run_command};
use crate::background::kill_points::KillPoint;

/// The disks of the tests, each with the number of its layers without a path.
const DISKS: [(Disk, usize); 4] = [
    (Disk::WithOverlay, 0),
    (Disk::ReadOnly, 0),
    (Disk::WithTemporaryOverlay, 1),
    (Disk::WithOnlyTemporaryOverlays, 2),
];

/// A kind of disk.
#[derive(Clone, Copy, Debug)]
enum Disk {
    WithOverlay,
    ReadOnly,
    WithTemporaryOverlay,
    WithOnlyTemporaryOverlays,
}

impl Disk {
    /// Returns the spec of the disk, and creates its layers.
    fn spec(self, files: &Path) -> Value {
        let layers = ["first", "second"].map(|name| files.join(name));
        for layer in &layers {
            fs::write(layer, "layer").unwrap();
        }
        match self {
            Self::WithOverlay => {
                json!({ "path": "/disk", "layers": layers, "overlay": "/overlay" })
            }
            Self::ReadOnly => json!({ "path": "/disk", "layers": layers, "read_only": true }),
            Self::WithTemporaryOverlay => {
                json!({ "path": "/disk", "layers": layers, "temporary_overlay": "/var/tmp" })
            }
            Self::WithOnlyTemporaryOverlays => {
                json!({ "path": "/disk", "temporary_overlay": "/var/tmp" })
            }
        }
    }
}

impl Interrupted {
    /// Starts a VM with this disk, merges its layers, and kills the command at this point.
    fn merged(disk: Disk, point: KillPoint) -> Self {
        let vm = Self::start(|files| json!({ "disks": [disk.spec(files)] }));
        vm.kill(point, "merges", "the_killed_merge")
    }

    /// Returns the recorded layers after the next command.
    fn layers(&self) -> Vec<PathBuf> {
        self.recorded_spec("web").disks.remove(0).layers
    }

    /// Returns the paths of files of the test.
    fn paths<const COUNT: usize>(&self, names: [&str; COUNT]) -> [PathBuf; COUNT] {
        names.map(|name| self.files.join(name))
    }

    /// Returns whether the merge has no recorded result.
    fn is_unfinished(&self) -> bool {
        let merge = self.directory("web").unfinished_merge().unwrap();
        let is_unfinished = self.files.join("images/vms/web/vm.json.merge").exists();
        assert_eq!(merge.is_some(), is_unfinished);
        is_unfinished
    }
}

#[test]
#[ignore = "is the command of the other tests"]
fn the_killed_merge() {
    run_command(|vm, files| {
        let merged = files.join("merged");
        // The layers of these tests have no content to merge.
        fs::write(&merged, "merged").unwrap();
        let disk = &vm.recorded().unwrap().spec.disks[0];
        let is_same = |(other, _): &&(Disk, usize)| {
            let DiskSpec { layers, .. } = disk;
            match other {
                Disk::WithOnlyTemporaryOverlays => layers.is_empty(),
                Disk::WithTemporaryOverlay => {
                    !layers.is_empty() && disk.temporary_overlay.is_some()
                }
                _ => disk.temporary_overlay.is_none(),
            }
        };
        let (_, unlisted) = DISKS.iter().find(is_same).unwrap();
        let count = disk.layers.len() + unlisted;
        vm.replace_merged_layers(disk, count, &merged).unwrap();
    });
}

#[test]
fn the_original_layers_can_be_removed_after_the_next_command() {
    for (disk, _) in DISKS {
        let interrupted = Interrupted::merged(disk, KillPoint::LayersReplaced);
        let merged = interrupted.paths(["merged"]);
        assert_eq!(interrupted.layers(), merged, "{disk:?}");
        assert!(!interrupted.is_unfinished());
        for layer in interrupted.paths(["first", "second"]) {
            fs::remove_file(layer).unwrap();
        }
        interrupted.restart();
        assert_eq!(interrupted.layers(), merged, "{disk:?}");
    }
}

#[test]
fn a_disk_without_a_request_keeps_its_layers() {
    for (disk, _) in DISKS {
        let interrupted = Interrupted::merged(disk, KillPoint::MergeAnnounced);
        let before = interrupted.vm("web").recorded().unwrap().spec;
        assert_eq!(interrupted.layers(), before.disks[0].layers, "{disk:?}");
        // The process can still have the request.
        assert!(interrupted.is_unfinished());
        interrupted.restart();
        assert_eq!(interrupted.layers(), before.disks[0].layers, "{disk:?}");
        assert!(!interrupted.is_unfinished());
    }
}

#[test]
fn a_process_cannot_name_another_layer() {
    for (disk, _) in DISKS {
        let interrupted = Interrupted::merged(disk, KillPoint::LayersReplaced);
        let before = interrupted.vm("web").recorded().unwrap().spec;
        let [foreign, first, second] = interrupted.paths(["foreign", "first", "second"]);
        fs::write(&foreign, "data of another VM").unwrap();
        interrupted.processes.change(|vm| {
            vm.spec.disks[0].layers = vec![foreign];
        });
        // Also without the original layers.
        for removed in [None, Some(first), Some(second)] {
            if let Some(layer) = removed {
                fs::remove_file(layer).unwrap();
            }
            assert_eq!(interrupted.layers(), before.disks[0].layers, "{disk:?}");
        }
    }
}

#[test]
fn the_files_decide_after_the_end_of_the_process() {
    for are_removed in [false, true] {
        let interrupted = Interrupted::merged(Disk::WithOverlay, KillPoint::LayersReplaced);
        let [first, second, merged] = interrupted.paths(["first", "second", "merged"]);
        let expected = if are_removed {
            fs::remove_file(&first).unwrap();
            vec![merged]
        } else {
            vec![first, second]
        };
        interrupted.restart();
        assert_eq!(interrupted.layers(), expected);
        assert!(!interrupted.is_unfinished());
    }
}
