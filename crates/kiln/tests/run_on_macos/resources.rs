//! A test that repeated operations use no further resources of the host.

use std::fs::{self, File};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use kiln_lab_files::{is_met_within, run_program};

use super::Host;

/// What a VM uses on the host.
#[derive(Debug, Eq, PartialEq)]
struct Resources {
    /// The open files of the process of the VM.
    open_files: usize,
    /// The threads of the process of the VM.
    threads: usize,
    /// The number of processes that the process of the VM has started.
    helpers: usize,
    /// The files in the directory of the test and in the runtime directory.
    files: Vec<String>,
}

/// Returns the number of lines that a command prints about a process.
fn lines_about(process: i32, program: &str, arguments: &[&str]) -> usize {
    let mut command = Command::new(program);
    let output = run_program(command.args(arguments).arg(process.to_string())).unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).lines().count()
}

/// Adds the paths of all files in a directory to a list.
fn add_files(directory: &Path, files: &mut Vec<String>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        files.push(path.display().to_string());
        if path.is_dir() {
            add_files(&path, files);
        }
    }
}

impl Host {
    /// Returns what the VM `web` uses now.
    fn resources(&self) -> Resources {
        let process = self.process_of("web");
        let mut files = Vec::new();
        add_files(&self.directory, &mut files);
        files.sort();
        Resources {
            open_files: lines_about(process, "lsof", &["-nP", "-p"]),
            threads: lines_about(process, "ps", &["-M", "-p"]),
            helpers: self.helpers_of("web").len(),
            files,
        }
    }

    /// Performs each of the operations that create something and remove it again.
    fn operate(&self, round: u32) {
        self.output_of(&["pause", "web"]);
        self.output_of(&["resume", "web"]);
        self.output_of(&["metrics", "web"]);
        self.ask(
            "web",
            &format!("echo round $(({round}+0)) ends"),
            &format!("round {round} ends"),
        );
        self.output_of(&["balloon", "web", "--size=32MiB"]);
        self.output_of(&["balloon", "web", "--size=0B"]);

        let disk = self.output_of(&["device", "add", "web", "--disk=path=disk"]);
        self.output_of(&["device", "rm", "web", disk.trim()]);

        self.output_of(&["snapshot", "create", "web", "full"]);
        self.output_of(&["snapshot", "create", "--parent=full", "web", "later"]);
        for snapshot in ["full", "later"] {
            fs::remove_dir_all(self.directory.join(snapshot)).unwrap();
        }
        self.output_of(&["fork", "--name=one", "web"]);
        self.output_of(&["rm", "--force", "one"]);
    }
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn repeated_operations_use_no_further_resources() {
    let host = Host::new();
    let disk = File::create(host.directory.join("disk")).unwrap();
    disk.set_len(1 << 20).unwrap();
    host.start_forkable(&[
        "--set=lifecycle.hotplug=true",
        "--set=memory.track_changes=true",
        "--set=balloon.size=0B",
    ]);
    // After each write to the disk, a fork adds a layer to it.
    let command = "busybox mount -t proc none /proc; busybox mount -o remount,ro /; \
                   busybox touch /file || echo the disk is $((1))mmutable";
    host.ask("web", command, "the disk is 1mmutable");
    // Some files and threads exist only after their first use.
    host.operate(0);
    let first = host.resources();
    for round in 1..=10 {
        host.operate(round);
    }
    // The process can still be closing the last connections.
    is_met_within(Duration::from_secs(10), || host.resources() == first);
    assert_eq!(host.resources(), first);
}
