//! Tests of forks whose command is killed between two steps.

use std::fs;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use kiln_image_store::ImageStore;
use kiln_test_files::TestDirectory;
use serde_json::json;

use super::simulated_vm::{Processes, write_header};
use super::*;
use crate::background::kill_points::tests::{directory_of_command, kill_at};
use crate::runtime_directory::VmDirectory;

/// The name of the test that is the killed command.
const COMMAND: &str = "background::forking::tests::interruptions::the_killed_command";

/// The points before the request for the fork.
const BEFORE: [KillPoint; 2] = [KillPoint::ForkAnnounced, KillPoint::ChildrenAnnounced];

/// The points after the response.
const AFTER: [KillPoint; 3] = [
    KillPoint::Forked,
    KillPoint::ForkRecorded,
    KillPoint::ChildRecorded,
];

/// A VM `web` with an overlay, whose fork into two children is interrupted.
struct Interrupted {
    /// The files of the test.
    files: TestDirectory,
    /// The processes of the VM and its children.
    processes: Processes,
}

impl Interrupted {
    /// Starts the VM, forks it, and kills the command at this point.
    fn at(point: KillPoint) -> Self {
        let interrupted = Self {
            files: TestDirectory::new("killed"),
            processes: Processes::default(),
        };
        let overlay = interrupted.overlay("");
        write_header(&overlay, 1, 0, false);
        let disks = json!([{ "path": "/disk", "overlay": overlay }]);
        let vm = running_vm(spec(json!({ "disks": disks })));
        let claim = interrupted.directory("web").claim().unwrap();
        let directory = claim.directory();
        directory.write_background_vm(&vm).unwrap();
        let listener = UnixListener::bind(directory.api_socket()).unwrap();
        let lock = claim.lock().to_file().unwrap();
        let parent = interrupted.files.join("kiln");
        interrupted
            .processes
            .start(&parent, listener, vm, vec![lock]);
        claim.keep();
        kill_at(point, COMMAND, &interrupted.files);
        interrupted
    }

    /// Returns the path of an overlay with this suffix.
    fn overlay(&self, suffix: &str) -> PathBuf {
        self.files.join(format!("web.overlay{suffix}"))
    }

    /// Returns the runtime directory.
    fn runtime_directory(&self) -> RuntimeDirectory {
        runtime_directory_in(&self.files)
    }

    /// Returns the directory of a VM.
    fn directory(&self, name: &str) -> VmDirectory {
        self.runtime_directory().vm(name)
    }

    /// Returns the names of the VMs that `kiln ps` lists.
    fn names(&self) -> Vec<String> {
        let vms = self.runtime_directory().vms().unwrap();
        vms.iter().map(|vm| vm.name().to_owned()).collect()
    }

    /// Returns the recorded layers and the overlay of a VM once the next command changes it.
    fn overlays_of(&self, name: &str) -> Vec<PathBuf> {
        let vm = BackgroundVm::new(self.directory(name));
        drop(vm.begin_change().unwrap());
        let disk = self.directory(name).read_vm().unwrap().spec.disks.remove(0);
        disk.layers.into_iter().chain(disk.overlay).collect()
    }

    /// Returns the overlays that exist.
    fn files(&self) -> Vec<PathBuf> {
        let entries = fs::read_dir(&*self.files).unwrap();
        let mut paths: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
        paths.retain(|path| path.to_string_lossy().contains(".overlay"));
        paths.sort();
        paths
    }
}

impl Drop for Interrupted {
    fn drop(&mut self) {
        self.processes.end();
    }
}

/// Returns the runtime directory of a test. That of the command results from its environment.
fn runtime_directory_in(files: &Path) -> RuntimeDirectory {
    let store = ImageStore::new(files.join("images"));
    RuntimeDirectory::at(files.join("kiln")).with_store(Some(store))
}

#[test]
#[ignore = "is the command of the other tests"]
fn the_killed_command() {
    if let Some(files) = directory_of_command() {
        let vm = BackgroundVm::new(runtime_directory_in(&files).vm("web"));
        let options = ForkOptions {
            names: ChildNames::Numbered(NonZeroU32::new(2).unwrap()),
            ..no_children()
        };
        vm.fork(&options).unwrap();
    }
}

#[test]
fn a_fork_that_has_not_happened_leaves_nothing() {
    for point in BEFORE {
        let interrupted = Interrupted::at(point);
        assert_eq!(interrupted.names(), ["web"], "{point:?}");
        // The names are free again.
        interrupted.directory("web-1").claim().unwrap();
        let old = [interrupted.overlay("")];
        assert_eq!(interrupted.overlays_of("web"), old, "{point:?}");
        interrupted.processes.end();
        assert_eq!(interrupted.overlays_of("web"), old, "{point:?}");
        if point == KillPoint::ChildrenAnnounced {
            assert_eq!(interrupted.files(), old);
        }
        let unfinished = interrupted.directory("web").unfinished_fork();
        assert_eq!(unfinished.unwrap(), None, "{point:?}");
    }
}

#[test]
fn the_next_command_finds_the_children_and_the_overlays() {
    for point in AFTER {
        for are_running in [true, false] {
            let interrupted = Interrupted::at(point);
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
            assert_eq!(interrupted.files().len(), 4, "{context}");
        }
    }
}

#[test]
fn a_restart_of_the_host_does_not_lose_the_overlay() {
    let interrupted = Interrupted::at(KillPoint::Forked);
    interrupted.processes.end();
    fs::remove_dir_all(interrupted.files.join("kiln")).unwrap();
    assert_eq!(interrupted.names(), ["web"]);
    let expected = [interrupted.overlay(""), interrupted.overlay(".1")];
    assert_eq!(interrupted.overlays_of("web"), expected);
}

#[test]
fn a_child_of_a_killed_command_can_be_removed() {
    let interrupted = Interrupted::at(KillPoint::Forked);
    let child = BackgroundVm::new(interrupted.directory("web-1"));
    let names = interrupted.names();
    assert!(names.contains(&"web-1".to_owned()), "{names:?}");
    child.remove(crate::removable::Removable::Any).unwrap();
    assert_eq!(interrupted.names(), ["web", "web-2"]);
    assert!(!interrupted.directory("web-1").api_socket().exists());
}
