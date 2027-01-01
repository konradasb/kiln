//! Checks of optional host features through files.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use rustix::io::Errno;

use crate::doctor::finding::Finding;

/// The file system of a host.
#[derive(Debug)]
pub(super) struct HostFiles {
    /// The root directory, which is not `/` in tests.
    root: PathBuf,
}

/// A device node that a feature requires.
#[derive(Debug)]
struct DeviceNode {
    /// The name of the part.
    subject: &'static str,
    /// The path, relative to the root.
    path: &'static str,
    /// The feature that requires the node.
    purpose: &'static str,
    /// The kernel module that provides the node.
    module: &'static str,
}

/// The device nodes for which only the access is checked.
const DEVICE_NODES: &[DeviceNode] = &[
    DeviceNode {
        subject: "tap",
        path: "dev/net/tun",
        purpose: "networks on tap devices",
        module: "tun",
    },
    DeviceNode {
        subject: "vhost-net",
        path: "dev/vhost-net",
        purpose: "networks with vhost-net",
        module: "vhost_net",
    },
];

/// Returns whether the device rules of a container refused to open a device, for which the kernel
/// uses `EPERM`. The permissions of the file cause `EACCES`.
pub(super) fn is_refused_to_container(error: &io::Error) -> bool {
    error.raw_os_error() == Some(Errno::PERM.raw_os_error())
}

/// Returns the permanent fix for a user without access to a device node.
pub(super) fn permanent_access(path: &str) -> String {
    let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    format!(
        "KERNEL==\"{name}\", GROUP=\"kvm\", MODE=\"0660\" in /etc/udev/rules.d/90-kiln.rules, for the \
         group kvm"
    )
}

/// Returns the permanent fix for a setting of the kernel in `/proc/sys`.
pub(super) fn permanent_setting(setting: &str) -> String {
    format!("the line {setting} in /etc/sysctl.d/90-kiln.conf")
}

impl HostFiles {
    /// Returns the files of the current host.
    pub(super) fn of_this_host() -> Self {
        Self::in_directory(Path::new("/"))
    }

    /// Returns the files in a directory that simulates a host.
    pub(super) fn in_directory(root: &Path) -> Self {
        let root = root.to_owned();
        Self { root }
    }

    /// Runs all checks.
    pub(super) fn check(&self) -> Vec<Finding> {
        let mut findings = vec![self.kernel()];
        findings.extend(DEVICE_NODES.iter().map(|node| self.device_node(node)));
        findings.push(self.forwarding());
        findings.push(self.huge_pages());
        findings.push(self.control_groups());
        findings.extend(self.isolation());
        findings
    }

    /// Returns the path of a file of the host.
    pub(super) fn path(&self, path: impl AsRef<Path>) -> PathBuf {
        self.root.join(path)
    }

    /// Returns the content of a small file without the newline at the end.
    pub(super) fn read(&self, path: impl AsRef<Path>) -> io::Result<String> {
        let text = fs::read_to_string(self.path(path))?;
        Ok(text.trim().to_owned())
    }

    /// Opens a file for reading and writing.
    fn open(&self, path: &str) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.path(path))
    }

    /// Reports the kernel version. The required features are tested instead, because distributions
    /// backport them to older versions.
    fn kernel(&self) -> Finding {
        let release = self.read("proc/sys/kernel/osrelease");
        let release = release.unwrap_or_else(|_| "of an unknown version".to_owned());
        Finding::good("kernel", format!("Linux {release}"))
    }

    /// Checks the access to a device node.
    fn device_node(&self, node: &DeviceNode) -> Finding {
        let DeviceNode {
            subject,
            path,
            purpose,
            module,
        } = node;
        match self.open(path) {
            Ok(_) => Finding::good(subject, format!("/{path} works, for {purpose}")),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                let detail = format!("this user may not open /{path}, for {purpose}");
                if is_refused_to_container(&error) {
                    let fix =
                        format!("add the device to the container, such as with --device /{path}");
                    return Finding::limited(subject, detail, fix);
                }
                let fix = format!("sudo setfacl -m u:$USER:rw /{path}");
                Finding::limited(subject, detail, fix).with_permanent_fix(permanent_access(path))
            }
            Err(error) => Finding::limited(
                subject,
                format!("no {purpose}: /{path}: {error}"),
                format!("sudo modprobe {module}, or add /{path} to the container"),
            )
            .with_permanent_fix(format!(
                "the line {module} in /etc/modules-load.d/kiln.conf"
            )),
        }
    }

    /// Checks whether guests in networks of Kiln can reach other hosts.
    fn forwarding(&self) -> Finding {
        /// The part of the host.
        const SUBJECT: &str = "forwarding";
        match self.read("proc/sys/net/ipv4/ip_forward") {
            Ok(value) if value != "0" => {
                Finding::good(SUBJECT, "on, so guests with `--net` reach other hosts")
            }
            _ => Finding::limited(
                SUBJECT,
                "off, so guests with `--net` reach only this host",
                "sudo sysctl net.ipv4.ip_forward=1",
            )
            .with_permanent_fix(permanent_setting("net.ipv4.ip_forward=1")),
        }
    }

    /// Checks the huge pages for guests.
    fn huge_pages(&self) -> Finding {
        /// The part of the host.
        const SUBJECT: &str = "huge pages";
        let transparent = self.read("sys/kernel/mm/transparent_hugepage/enabled");
        let transparent = transparent.unwrap_or_default();
        let reserved = self.read("proc/sys/vm/nr_hugepages").unwrap_or_default();
        let reserved: u64 = reserved.parse().unwrap_or(0);
        if reserved == 0 && (transparent.is_empty() || transparent.contains("[never]")) {
            return Finding::limited(
                SUBJECT,
                "none are reserved, and transparent ones are off, so guests are slower",
                "echo madvise | sudo tee /sys/kernel/mm/transparent_hugepage/enabled",
            )
            .with_permanent_fix("the kernel argument transparent_hugepage=madvise");
        }
        let chosen = transparent
            .split(['[', ']'])
            .nth(1)
            .unwrap_or("not supported");
        Finding::good(
            SUBJECT,
            format!("{reserved} reserved; transparent: {chosen}"),
        )
    }

    /// Checks whether the resources of a VM can be limited.
    fn control_groups(&self) -> Finding {
        /// The part of the host.
        const SUBJECT: &str = "cgroups";
        match self.read("sys/fs/cgroup/cgroup.controllers") {
            Ok(controllers) => Finding::good(SUBJECT, format!("version 2, with {controllers}")),
            Err(_) => Finding::limited(
                SUBJECT,
                "not version 2, so the jailer cannot limit VMs",
                "boot with systemd.unified_cgroup_hierarchy=1",
            ),
        }
    }
}
