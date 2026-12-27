//! Jails for guests of Kiln, each with its own user, network namespace, tap device and control
//! group.

use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{fs, process};

use crate::control::{ControlError, ControlledVmm};
use crate::guest::Launcher;
use crate::network_namespace::TAP;
use crate::vmm::Vmm;

/// The user of the first jail. Each of the following jails has the next number. No program of a
/// host uses these numbers.
const FIRST_USER: usize = 610_000;

/// The mount point of the control group file system.
const CONTROL_GROUPS: &str = "/sys/fs/cgroup";

/// The CPU weight of a process or a control group, unless it is changed.
const DEFAULT_CPU_WEIGHT: usize = 100;

/// The highest CPU weight that Linux accepts for a control group.
const MAX_CPU_WEIGHT: usize = 10_000;

/// Prepared jails without processes. Their network namespaces and control groups are removed on
/// drop, when all processes must have ended. The root directories remain.
#[derive(Debug)]
pub(crate) struct Jails {
    /// The directory with the root directories.
    directory: PathBuf,
    /// The prefix of the network namespaces, and the parent of the control groups.
    name: String,
    /// The number of jails.
    count: usize,
}

impl Jails {
    /// Prepares jails in `directory`, which is empty. The root directory of each jail has a hard
    /// link to each of `files`, so all guests share the page cache of these files.
    pub(crate) fn prepare(directory: &Path, files: &[PathBuf], count: usize) -> io::Result<Self> {
        // From here on, a drop removes everything that was created.
        let jails = Self {
            directory: directory.to_owned(),
            name: format!("kiln-bench-{}", process::id()),
            count,
        };
        jails.create_group()?;
        for file in files {
            fs::set_permissions(file, fs::Permissions::from_mode(0o644))?;
        }
        let mut networks = String::new();
        for number in 0..count {
            let root = jails.root(number);
            fs::create_dir(&root)?;
            for file in files {
                fs::hard_link(file, root.join(file.file_name().unwrap_or_default()))?;
            }
            networks.push_str("netns add ");
            networks.push_str(&jails.namespace(number));
            networks.push('\n');
        }
        ip(&[], &networks)?;
        for number in 0..count {
            let user = user(number);
            let devices =
                format!("tuntap add {TAP} mode tap vnet_hdr user {user}\nlink set {TAP} up\n");
            ip(&["-n", &jails.namespace(number)], &devices)?;
        }
        Ok(jails)
    }

    /// Creates the parent of the control groups, with a CPU weight for all jails.
    ///
    /// With the default weight, all guests together get as much CPU time as one process outside of
    /// the group. On a busy host, a guest of a large burst then takes seconds to answer.
    fn create_group(&self) -> io::Result<()> {
        let group = Path::new(CONTROL_GROUPS).join(&self.name);
        fs::create_dir(&group)?;
        let weight = group.join("cpu.weight");
        // Without the CPU controller, each thread has its own share.
        if weight.exists() {
            let total = DEFAULT_CPU_WEIGHT.saturating_mul(self.count);
            fs::write(weight, total.clamp(1, MAX_CPU_WEIGHT).to_string())?;
        }
        Ok(())
    }

    /// Starts Kiln in a jail, and waits until its API answers.
    pub(crate) fn start<'a>(
        &self,
        launcher: &'a Launcher,
        number: usize,
    ) -> Result<ControlledVmm<'a>, ControlError> {
        let root = self.root(number);
        // The jail creates this directory for the sockets.
        let sockets = root.join("run");
        ControlledVmm::start_with(launcher, Vmm::Kiln, &sockets, |command| {
            let mut jail = Command::new(command.get_program());
            jail.arg("jail").arg("--root").arg(&root);
            jail.args(["--user", &user(number).to_string()]);
            jail.arg("--network-namespace")
                .arg(Path::new("/run/netns").join(self.namespace(number)));
            jail.args(["--cgroup", &format!("{}/{number}", self.name)]);
            jail.args(["--cgroup-limit", "memory.max=1G"]);
            jail.args(["--cgroup-limit", "pids.max=64"]);
            jail
        })
    }

    /// Returns the root directory of a jail.
    fn root(&self, number: usize) -> PathBuf {
        self.directory.join(number.to_string())
    }

    /// Returns the name of the network namespace of a jail.
    fn namespace(&self, number: usize) -> String {
        format!("{}-{number}", self.name)
    }

    /// Removes the namespaces and the control groups that exist.
    fn remove(&self) -> io::Result<()> {
        let mut networks = String::new();
        for number in 0..self.count {
            let namespace = self.namespace(number);
            if Path::new("/run/netns").join(&namespace).exists() {
                networks.push_str("netns delete ");
                networks.push_str(&namespace);
                networks.push('\n');
            }
        }
        ip(&[], &networks)?;
        let group = Path::new(CONTROL_GROUPS).join(&self.name);
        if !group.exists() {
            return Ok(());
        }
        for entry in fs::read_dir(&group)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                fs::remove_dir(entry.path())?;
            }
        }
        fs::remove_dir(group)
    }
}

impl Drop for Jails {
    fn drop(&mut self) {
        if let Err(error) = self.remove() {
            eprintln!("cannot remove the jails: {error}");
        }
    }
}

/// Returns the user of a jail.
fn user(number: usize) -> usize {
    FIRST_USER.saturating_add(number)
}

/// Runs a list of `ip` commands in one process.
fn ip(options: &[&str], commands: &str) -> io::Result<()> {
    let mut ip = Command::new("ip")
        .args(options)
        .args(["-batch", "-"])
        .stdin(Stdio::piped())
        .spawn()?;
    if let Some(mut input) = ip.stdin.take() {
        input.write_all(commands.as_bytes())?;
    }
    if ip.wait()?.success() {
        Ok(())
    } else {
        Err(io::Error::other("an ip command failed"))
    }
}
