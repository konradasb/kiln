//! Total host memory of a set of processes.
//!
//! A control group also counts memory that does not belong to a process: page tables, and the
//! memory of KVM and other parts of the kernel for a guest.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io, process};

use thiserror::Error;

/// The mount point of the control group file system.
const CONTROL_GROUPS: &str = "/sys/fs/cgroup";

/// The error of an operation on a control group.
#[derive(Debug, Error)]
#[error("{}: {source}", path.display())]
pub(crate) struct MemoryGroupError {
    /// The path of the group or of a file in it.
    path: PathBuf,
    /// The cause.
    source: io::Error,
}

/// A control group with memory accounting and no limits. It is removed on drop, when its processes
/// must have ended.
#[derive(Debug)]
pub(crate) struct MemoryGroup {
    /// The path of the group.
    path: PathBuf,
}

impl MemoryGroup {
    /// Creates an empty group.
    pub(crate) fn create() -> Result<Self, MemoryGroupError> {
        let path = PathBuf::from(CONTROL_GROUPS).join(format!("kiln-bench-{}", process::id()));
        match fs::create_dir(&path) {
            Ok(()) => Ok(Self { path }),
            Err(source) => Err(MemoryGroupError { path, source }),
        }
    }

    /// Returns a command that joins the group and then executes `command`. Only the program, the
    /// arguments and the environment are preserved.
    pub(crate) fn joining(&self, command: &Command) -> Command {
        let mut joining = Command::new("/bin/sh");
        joining
            .args(["-c", r#"echo $$ > "$0" && exec "$@""#])
            .arg(self.path.join("cgroup.procs"))
            .arg(command.get_program())
            .args(command.get_args());
        for (name, value) in command.get_envs() {
            match value {
                Some(value) => joining.env(name, value),
                None => joining.env_remove(name),
            };
        }
        joining
    }

    /// Returns the directories under `/proc` of the processes in the group.
    pub(crate) fn processes(&self) -> Result<BTreeSet<PathBuf>, MemoryGroupError> {
        let path = self.path.join("cgroup.procs");
        let list = fs::read_to_string(&path).map_err(|source| MemoryGroupError { path, source })?;
        Ok(list
            .lines()
            .map(|process| Path::new("/proc").join(process))
            .collect())
    }

    /// Returns the current memory use of the group in MiB.
    pub(crate) fn used_mib(&self) -> Result<f64, MemoryGroupError> {
        let path = self.path.join("memory.current");
        fs::read_to_string(&path)
            .and_then(|text| text.trim().parse::<f64>().map_err(io::Error::other))
            .map(|bytes| bytes / (1024.0 * 1024.0))
            .map_err(|source| MemoryGroupError { path, source })
    }
}

impl Drop for MemoryGroup {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir(&self.path) {
            eprintln!("cannot remove {}: {error}", self.path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn a_joining_command_keeps_the_arguments_and_the_environment() {
        // A regular file replaces the process list of the group.
        let directory = TestDirectory::new("bench-group");
        let path = directory.join("group");
        fs::create_dir(&path).unwrap();
        let group = MemoryGroup { path: path.clone() };
        let mut command = Command::new("printf");
        command.args(["%s|", "two words", "$HOME"]);
        command.env("KILN_TEST", "kept");
        let joining = group.joining(&command);
        assert!(joining.get_envs().eq(command.get_envs()));
        let output = { joining }.output().unwrap();
        assert_eq!(output.stdout, b"two words|$HOME|");
        let joined = fs::read_to_string(path.join("cgroup.procs")).unwrap();
        assert!(joined.trim().parse::<u32>().is_ok());
        fs::remove_file(path.join("cgroup.procs")).unwrap();
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn a_group_counts_the_memory_of_its_processes() {
        let group = MemoryGroup::create().unwrap();
        let before = group.used_mib().unwrap();
        // The shell keeps the 8 MiB in a variable while it waits.
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "held=$(head -c 8388608 /dev/zero | tr '\\0' x); read -r line",
        ]);
        let mut child = group
            .joining(&command)
            .stdin(process::Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_secs(1));
        let during = group.used_mib().unwrap();
        let processes = group.processes().unwrap();
        assert!(processes.contains(&Path::new("/proc").join(child.id().to_string())));
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(
            during - before >= 8.0,
            "{before} MiB before, {during} MiB during"
        );
    }
}
