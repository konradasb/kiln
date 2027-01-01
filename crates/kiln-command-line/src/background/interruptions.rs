//! Tests of changes whose command is killed between two steps.
//!
//! Each test starts a simulated VM and runs a command in a second process, which kills itself at a
//! [`KillPoint`]. The next command must then find a record that agrees with the VM.

mod forks;
mod merges;
mod migrations;
mod settings;
pub(super) mod simulated_vm;

use std::fs;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use kiln_image_store::ImageStore;
use kiln_spec::VmSpec;
use kiln_test_files::TestDirectory;
use serde_json::Value;

use super::BackgroundVm;
use super::kill_points::KillPoint;
use super::kill_points::tests::{directory_of_command, kill_at};
use super::tests::running_vm;
use crate::runtime_directory::{RuntimeDirectory, VmDirectory};
use simulated_vm::Processes;

/// A running VM `web`, one of whose changes is interrupted.
struct Interrupted {
    /// The files of the test.
    files: TestDirectory,
    /// The processes of the VM and its children.
    processes: Processes,
}

impl Interrupted {
    /// Starts a VM with the spec that `spec` returns for the directory of the test.
    fn start(spec: impl FnOnce(&Path) -> Value) -> Self {
        let interrupted = Self {
            files: TestDirectory::new("killed"),
            processes: Processes::default(),
        };
        let mut spec: VmSpec = serde_json::from_value(spec(&interrupted.files)).unwrap();
        spec.name_devices();
        let vm = running_vm(spec);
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
        interrupted
    }

    /// Kills the command in the test `name` of the module `module` at this point.
    fn kill(self, point: KillPoint, module: &str, name: &str) -> Self {
        let command = format!("background::interruptions::{module}::{name}");
        kill_at(point, &command, &self.files);
        self
    }

    /// Returns the runtime directory.
    fn runtime_directory(&self) -> RuntimeDirectory {
        runtime_directory_in(&self.files)
    }

    /// Returns the directory of a VM.
    fn directory(&self, name: &str) -> VmDirectory {
        self.runtime_directory().vm(name)
    }

    /// Returns a VM.
    fn vm(&self, name: &str) -> BackgroundVm {
        BackgroundVm::new(self.directory(name))
    }

    /// Returns the names of the VMs that `kiln ps` lists.
    fn names(&self) -> Vec<String> {
        let vms = self.runtime_directory().vms().unwrap();
        vms.iter().map(|vm| vm.name().to_owned()).collect()
    }

    /// Returns the recorded spec of a VM once the next command changes it.
    fn recorded_spec(&self, name: &str) -> VmSpec {
        let vm = self.vm(name);
        let _change = vm.begin_change().unwrap();
        vm.recorded().unwrap().spec
    }

    /// Simulates a restart of the host.
    fn restart(&self) {
        self.processes.end();
        fs::remove_dir_all(self.files.join("kiln")).unwrap();
        assert_eq!(self.names(), ["web"]);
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

/// Runs a command for the VM `web` of a test, if this process is the command.
fn run_command(command: impl FnOnce(&BackgroundVm, PathBuf)) {
    if let Some(files) = directory_of_command() {
        let vm = BackgroundVm::new(runtime_directory_in(&files).vm("web"));
        command(&vm, files);
    }
}
