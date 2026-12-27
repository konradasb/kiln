//! VMMs under test, and their configuration for the same guest.
//!
//! Each VMM runs as its documentation recommends for production, with its seccomp filters, and
//! starts in its fastest way: from a complete configuration, without API calls.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io};

use clap::ValueEnum;
use serde::Serialize;
use serde_json::{Value, json};

/// A virtual machine monitor under test.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Vmm {
    /// Kiln.
    Kiln,
    /// Firecracker.
    Firecracker,
    /// Cloud Hypervisor.
    CloudHypervisor,
}

impl Vmm {
    /// Returns the name for reports.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Kiln => "Kiln",
            Self::Firecracker => "Firecracker",
            Self::CloudHypervisor => "Cloud Hypervisor",
        }
    }

    /// Returns whether the VMM can fork a running VM.
    pub(crate) fn can_fork(self) -> bool {
        self == Self::Kiln
    }

    /// Returns the file name of the program.
    fn program(self) -> &'static str {
        match self {
            Self::Kiln => "kiln",
            Self::Firecracker => "firecracker",
            Self::CloudHypervisor => "cloud-hypervisor",
        }
    }

    /// Returns the name of the serial console in the guest, which receives the boot marker.
    fn console(self) -> &'static str {
        match self {
            // On aarch64, Cloud Hypervisor has a PL011 instead of a 16550.
            Self::CloudHypervisor if cfg!(target_arch = "aarch64") => "ttyAMA0",
            Self::Kiln | Self::Firecracker | Self::CloudHypervisor => "ttyS0",
        }
    }

    /// Returns the kernel command line of a guest.
    pub(crate) fn kernel_arguments(self) -> String {
        format!("console={} {COMMON_ARGUMENTS}", self.console())
    }

    /// Adds the arguments for the fastest devices, where these are not the default. The guide of
    /// Firecracker recommends PCI for throughput and latency.
    pub(crate) fn hasten_devices(self, command: &mut Command) {
        match self {
            Self::Firecracker => {
                command.arg("--enable-pci");
            }
            Self::Kiln | Self::CloudHypervisor => {}
        }
    }
}

/// The kernel command line of every guest after the console: the defaults of Firecracker, and
/// `pci=noearly` from the defaults of Kiln, which omits exits in every VMM. Firecracker adds
/// `pci=off` itself if its devices are not on a PCI bus.
#[cfg(not(target_arch = "aarch64"))]
const COMMON_ARGUMENTS: &str = "quiet loglevel=1 reboot=k panic=1 nomodule i8042.noaux i8042.nomux \
     i8042.dumbkbd swiotlb=noforce pci=noearly root=/dev/vda ro init=/sbin/init";

/// The kernel command line of every guest after the console: the defaults of Firecracker without
/// those that only x86-64 has.
#[cfg(target_arch = "aarch64")]
const COMMON_ARGUMENTS: &str =
    "quiet loglevel=1 reboot=k panic=1 nomodule swiotlb=noforce root=/dev/vda ro init=/sbin/init";

/// The resources of a guest.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GuestSize {
    /// The number of vCPUs.
    pub(crate) vcpus: u8,
    /// The memory in MiB.
    pub(crate) memory_mib: u32,
}

impl GuestSize {
    /// The guest for the boot and memory metrics.
    pub(crate) const DEFAULT: Self = Self {
        vcpus: 1,
        memory_mib: 512,
    };

    /// The guest for metrics with many concurrent guests.
    pub(crate) const SMALL: Self = Self {
        vcpus: 1,
        memory_mib: 128,
    };

    /// Returns the memory in KiB.
    pub(crate) fn memory_kib(self) -> f64 {
        f64::from(self.memory_mib) * 1024.0
    }

    /// Returns the memory in the notation of Kiln.
    pub(crate) fn kiln_memory(self) -> String {
        format!("{}MiB", self.memory_mib)
    }

    /// Returns the machine configuration for Firecracker.
    pub(crate) fn firecracker_machine(self) -> Value {
        json!({ "vcpu_count": self.vcpus, "mem_size_mib": self.memory_mib })
    }
}

/// The programs and guest files of a benchmark.
#[derive(Clone, Debug)]
pub(crate) struct Artifacts {
    /// The directory with the programs of the VMMs.
    vmms: PathBuf,
    /// The guest kernel, in the format that all VMMs support.
    kernel: PathBuf,
    /// The root file system of the guests, which share it and mount it read-only.
    root_filesystem: PathBuf,
    /// The init of the guest, as a program for the host.
    test_guest: PathBuf,
}

impl Artifacts {
    /// Returns the files in a lab directory with the layout of `cargo xtask bench`.
    pub(crate) fn in_directory(directory: &Path) -> Self {
        let (kernel, root_filesystem) = if cfg!(target_arch = "aarch64") {
            ("guest/Image-aarch64", "guest/rootfs-aarch64.ext4")
        } else {
            ("guest/vmlinux-x86_64", "guest/rootfs-x86_64.ext4")
        };
        Self {
            vmms: directory.join("vmms"),
            kernel: directory.join(kernel),
            root_filesystem: directory.join(root_filesystem),
            test_guest: directory.join("guest/kiln-test-guest"),
        }
    }

    /// Returns the path of the program of a VMM.
    pub(crate) fn program(&self, vmm: Vmm) -> PathBuf {
        self.vmms.join(vmm.program())
    }

    /// Returns the path of the guest's init, whose latency test also runs on the host.
    pub(crate) fn test_guest(&self) -> PathBuf {
        self.test_guest.clone()
    }

    /// Returns the path of the guest kernel.
    pub(crate) fn kernel(&self) -> &Path {
        &self.kernel
    }

    /// Returns the path of the root file system.
    pub(crate) fn root_filesystem(&self) -> &Path {
        &self.root_filesystem
    }

    /// Returns the command that starts a VMM without a guest, with its API on `socket`.
    pub(crate) fn server_command(&self, vmm: Vmm, socket: &Path) -> Command {
        let mut command = Command::new(self.program(vmm));
        match vmm {
            Vmm::Kiln => command.args(["serve", "--socket"]),
            Vmm::Firecracker => command.arg("--api-sock"),
            Vmm::CloudHypervisor => command.arg("--api-socket"),
        };
        command.arg(socket);
        command
    }

    /// Returns the command of `virtiofsd`, the file server of Cloud Hypervisor, for a directory.
    /// `chroot` replaces the default sandbox, whose separate process would survive a killed server.
    pub(crate) fn file_server_command(&self, directory: &Path, socket: &Path) -> Command {
        let mut command = Command::new(self.vmms.join("virtiofsd"));
        command
            .args(["--sandbox", "chroot", "--shared-dir"])
            .arg(directory)
            .arg("--socket-path")
            .arg(socket);
        command
    }

    /// Returns the command that boots a guest immediately, with the console on its standard output.
    /// `scratch` is for the files of the VMM.
    pub(crate) fn boot_command(
        &self,
        vmm: Vmm,
        size: GuestSize,
        scratch: &Path,
    ) -> io::Result<Command> {
        let mut command = Command::new(self.program(vmm));
        match vmm {
            Vmm::Kiln => {
                command
                    // The runtime directory, which a killed VM leaves behind.
                    .env("XDG_RUNTIME_DIR", scratch)
                    .arg("run")
                    .arg("--kernel")
                    .arg(&self.kernel)
                    .args(["--arguments", &vmm.kernel_arguments()])
                    .arg("--disk")
                    .arg(format!(
                        "path={},read_only=true",
                        self.root_filesystem.display()
                    ))
                    .args(["--cpus", &size.vcpus.to_string()])
                    .args(["--memory", &size.kiln_memory()]);
            }
            Vmm::Firecracker => {
                let configuration = scratch.join("firecracker.json");
                fs::write(
                    &configuration,
                    self.firecracker_configuration(size).to_string(),
                )?;
                command
                    .args(["--no-api", "--config-file"])
                    .arg(configuration);
            }
            Vmm::CloudHypervisor => {
                command
                    .arg("--kernel")
                    .arg(&self.kernel)
                    .args(["--cmdline", &vmm.kernel_arguments()])
                    .arg("--disk")
                    .arg(format!(
                        "path={},readonly=on,image_type=raw",
                        self.root_filesystem.display()
                    ))
                    .args(["--cpus", &format!("boot={}", size.vcpus)])
                    .args(["--memory", &format!("size={}M", size.memory_mib)])
                    .args(["--serial", "tty", "--console", "off"]);
            }
        }
        Ok(command)
    }

    /// Returns the configuration file of Firecracker for a guest.
    fn firecracker_configuration(&self, size: GuestSize) -> Value {
        json!({
            "boot-source": self.firecracker_boot_source(),
            "drives": [self.firecracker_drive()],
            "machine-config": size.firecracker_machine(),
        })
    }

    /// Returns the kernel configuration for Firecracker.
    pub(crate) fn firecracker_boot_source(&self) -> Value {
        let arguments = Vmm::Firecracker.kernel_arguments();
        json!({ "kernel_image_path": self.kernel, "boot_args": arguments })
    }

    /// Returns the root disk configuration for Firecracker.
    pub(crate) fn firecracker_drive(&self) -> Value {
        json!({
            "drive_id": "root",
            "path_on_host": self.root_filesystem,
            // Firecracker would add another `root=` for a root device.
            "is_root_device": false,
            "is_read_only": true,
        })
    }
}
