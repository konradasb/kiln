//! Tests of forks whose command is killed between two steps.

use std::fs;
use std::num::NonZeroU32;
use std::path::PathBuf;

use serde_json::json;

use super::simulated_vm::write_header;
use super::{Interrupted, run_command};
use crate::background::forking::{ChildNames, ForkOptions};
use crate::background::kill_points::KillPoint;
use crate::removable::Removable;

/// The points before the request for the fork.
const BEFORE: [KillPoint; 2] = [KillPoint::ForkAnnounced, KillPoint::ChildrenAnnounced];

/// The points after the response.
const AFTER: [KillPoint; 3] = [
    KillPoint::Forked,
    KillPoint::ForkRecorded,
    KillPoint::ChildRecorded,
];

/// Starts a VM with an overlay, forks it into two children, and kills the command at this point.
fn forked(point: KillPoint) -> Interrupted {
    let vm = Interrupted::start(|files| {
        let overlay = files.join("web.overlay");
        write_header(&overlay, 1, 0, false);
        json!({ "disks": [{ "path": "/disk", "overlay": overlay }] })
    });
    vm.kill(point, "forks", "the_killed_command")
}

impl Interrupted {
    /// Returns the path of an overlay with this suffix.
    fn overlay(&self, suffix: &str) -> PathBuf {
        self.files.join(format!("web.overlay{suffix}"))
    }

    /// Returns the recorded layers and the overlay of a VM once the next command changes it.
    fn overlays_of(&self, name: &str) -> Vec<PathBuf> {
        drop(self.vm(name).begin_change().unwrap());
        let disk = self.directory(name).read_vm().unwrap().spec.disks.remove(0);
        disk.layers.into_iter().chain(disk.overlay).collect()
    }

    /// Returns the overlays that exist.
    fn overlay_files(&self) -> Vec<PathBuf> {
        let entries = fs::read_dir(&*self.files).unwrap();
        let mut paths: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
        paths.retain(|path| path.to_string_lossy().contains(".overlay"));
        paths.sort();
        paths
    }
}

#[test]
#[ignore = "is the command of the other tests"]
fn the_killed_command() {
    run_command(|vm, _| {
        let options = ForkOptions {
            names: ChildNames::Numbered(NonZeroU32::new(2).unwrap()),
            start: false,
            temporary_overlays: None,
            networks: std::collections::BTreeMap::new(),
        };
        vm.fork(&options).unwrap();
    });
}

#[test]
fn a_fork_that_has_not_happened_leaves_nothing() {
    for point in BEFORE {
        let interrupted = forked(point);
        assert_eq!(interrupted.names(), ["web"], "{point:?}");
        // The names are free again.
        interrupted.directory("web-1").claim().unwrap();
        let old = [interrupted.overlay("")];
        assert_eq!(interrupted.overlays_of("web"), old, "{point:?}");
        interrupted.processes.end();
        assert_eq!(interrupted.overlays_of("web"), old, "{point:?}");
        if point == KillPoint::ChildrenAnnounced {
            assert_eq!(interrupted.overlay_files(), old);
        }
        let unfinished = interrupted.directory("web").unfinished_fork();
        assert_eq!(unfinished.unwrap(), None, "{point:?}");
    }
}

#[test]
fn the_next_command_finds_the_children_and_the_overlays() {
    for point in AFTER {
        for are_running in [true, false] {
            let interrupted = forked(point);
            if !are_running {
                interrupted.processes.end();
            }
            let context = format!("{point:?}, {are_running}");
            assert_eq!(interrupted.names(), ["web", "web-1", "web-2"], "{context}");
            for (name, suffix) in [("web", ".1"), ("web-1", ".2"), ("web-2", ".3")] {
                let expected = [interrupted.overlay(""), interrupted.overlay(suffix)];
                assert_eq!(interrupted.overlays_of(name), expected, "{context}, {name}");
                let directory = interrupted.directory(name);
                assert_eq!(directory.unfinished_fork().unwrap(), None, "{context}");
            }
            let child = interrupted.directory("web-1").read_vm().unwrap();
            assert_eq!(child.name, "web-1");
            if are_running {
                assert_eq!(child.process.id, 100, "{context}");
            }
            assert_eq!(interrupted.overlay_files().len(), 4, "{context}");
        }
    }
}

#[test]
fn a_restart_of_the_host_does_not_lose_the_overlay() {
    let interrupted = forked(KillPoint::Forked);
    interrupted.restart();
    let expected = [interrupted.overlay(""), interrupted.overlay(".1")];
    assert_eq!(interrupted.overlays_of("web"), expected);
}

#[test]
fn a_child_of_a_killed_command_can_be_removed() {
    let interrupted = forked(KillPoint::Forked);
    let child = interrupted.vm("web-1");
    let names = interrupted.names();
    assert!(names.contains(&"web-1".to_owned()), "{names:?}");
    child.remove(Removable::Any).unwrap();
    assert_eq!(interrupted.names(), ["web", "web-2"]);
    assert!(!interrupted.directory("web-1").api_socket().exists());
}
