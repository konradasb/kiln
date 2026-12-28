//! The boot images and the kernel command line.

use std::net::Ipv4Addr;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::host_resources::{HostPath, HostUse};
use crate::{NetworkBackend, NetworkSpec, VmSpec, paths};

/// The default kernel command line. It selects the serial console, a reset method that Kiln
/// supports, and a reboot after a kernel panic.
#[cfg(not(target_arch = "x86_64"))]
const DEFAULT_ARGUMENTS: &str = "console=ttyS0 reboot=k panic=1";

/// The default kernel command line. `pci=noearly` omits a scan of the PCI bus through I/O ports
/// that Kiln does not have. Linux looks for chipsets with errata there, with up to 220 VM exits.
#[cfg(target_arch = "x86_64")]
const DEFAULT_ARGUMENTS: &str = "console=ttyS0 reboot=k panic=1 pci=noearly";

/// The additional arguments for guests with growable memory. The kernels of some distributions
/// leave hotplugged memory offline by default. Linux also uses it for unmovable allocations by
/// default, and could then not return the memory.
const GROWTH_ARGUMENTS: &str =
    " memhp_default_state=online memory_hotplug.online_policy=auto-movable";

/// The additional argument for guests with an `ip=` argument, which refers to a network card by the
/// name that the kernel gives it. By default, `udev` renames the card later, for example to `ens2`.
const INTERFACE_NAMES_ARGUMENT: &str = "net.ifnames=0";

/// The boot images and the kernel command line.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BootSpec {
    /// The kernel: an ELF file such as `vmlinux`, or a `bzImage`. On aarch64, a file in the
    /// format `Image`, which can be compressed. On both, also a unified kernel image. Required
    /// without `firmware`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::READ_FILE]))]
    pub kernel: Option<PathBuf>,
    /// UEFI firmware to start instead of a kernel: `CLOUDHV.fd` of EDK2, or
    /// `rust-hypervisor-firmware`. It starts the boot loader of the first bootable disk, which
    /// selects the kernel and its arguments. Only for x86-64.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::READ_FILE]))]
    pub firmware: Option<PathBuf>,
    /// The initial RAM filesystem. It replaces the one in a unified kernel image.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::READ_FILE]))]
    pub initramfs: Option<PathBuf>,
    /// The kernel command line. By default, Kiln generates it from the devices of the VM, and
    /// appends the one in a unified kernel image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    /// Arguments that are appended to the kernel command line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_arguments: Option<String>,
}

impl BootSpec {
    /// Returns all paths with the locations of their fields and the uses of the files.
    pub(crate) fn host_paths_mut(&mut self) -> impl Iterator<Item = HostPath<'_>> {
        HostUse::READ_FILE.of(paths::optional([
            ("kernel", &mut self.kernel),
            ("firmware", &mut self.firmware),
            ("initramfs", &mut self.initramfs),
        ]))
    }
}

/// The contents of a unified kernel image that affect the kernel command line. Other kernel files
/// have none.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EmbeddedBoot<'file> {
    /// Whether the file contains an initramfs.
    pub has_initramfs: bool,
    /// The kernel command line in the file.
    pub arguments: Option<&'file str>,
}

impl VmSpec {
    /// Returns the kernel command line for a kernel that is not in a unified kernel image.
    #[must_use]
    pub fn kernel_arguments(&self) -> String {
        self.kernel_arguments_with(EmbeddedBoot::default())
    }

    /// Returns the kernel command line for a kernel file with these contents.
    ///
    /// The arguments in the file follow those that Kiln generates, and precede the extra arguments
    /// of the spec. Linux uses the last value of most arguments.
    #[must_use]
    pub fn kernel_arguments_with(&self, embedded: EmbeddedBoot<'_>) -> String {
        let has_initramfs = self.boot.initramfs.is_some() || embedded.has_initramfs;
        let mut arguments = self.boot.arguments.clone().unwrap_or_else(|| {
            let (root, network) = if has_initramfs {
                (String::new(), None)
            } else {
                (self.root_argument(), self.network_argument())
            };
            let network = network.unwrap_or_default();
            let growth = self.memory.room_to_grow().map_or("", |_| GROWTH_ARGUMENTS);
            let file = embedded.arguments.map(|arguments| format!(" {arguments}"));
            let file = file.unwrap_or_default();
            format!("{DEFAULT_ARGUMENTS}{root}{network}{growth}{file}")
        });
        if let Some(extra) = &self.boot.extra_arguments {
            arguments.push(' ');
            arguments.push_str(extra);
        }
        arguments
    }

    /// Returns the position of the network card whose address Kiln gives to the guest: the first
    /// one with an automatic or a userspace network. All these networks have the same addresses, so
    /// the guest can use only one of them without a configuration of its own.
    #[must_use]
    pub fn position_of_addressed_network(&self) -> Option<usize> {
        let mut networks = self.networks.iter();
        networks.position(|card| card.backend != NetworkBackend::Tap)
    }

    /// Returns the argument for the root filesystem: the first disk, or the first pmem device of a
    /// VM without disks. An initramfs mounts the root filesystem itself.
    fn root_argument(&self) -> String {
        let disk = self.disks.first();
        let disk = disk.map(|disk| ("vda", disk.read_only));
        let pmem = self.pmem.first();
        let device = disk.or_else(|| pmem.map(|device| ("pmem0", device.read_only)));
        device.map_or_default(|(name, is_read_only)| {
            let access = if is_read_only { "ro" } else { "rw" };
            format!(" root=/dev/{name} {access}")
        })
    }

    /// Returns the arguments that configure the IP address of a network card, for guests without an
    /// initramfs. A guest with an initramfs usually loads the driver of the card from there, and
    /// receives the address by DHCP. The kernel would wait 12 s for the card before it starts the
    /// initramfs.
    fn network_argument(&self) -> Option<String> {
        let position = self.position_of_addressed_network()?;
        let (guest, gateway) = (NetworkSpec::GUEST_ADDRESS, NetworkSpec::GATEWAY);
        let host_bits = u32::BITS - u32::from(NetworkSpec::PREFIX);
        let mask = Ipv4Addr::from_bits(u32::MAX << host_bits);
        // Address, NFS server (empty), gateway, netmask, host name (empty), interface,
        // autoconfiguration protocol (off), DNS server.
        Some(format!(
            " ip={guest}::{gateway}:{mask}::eth{position}:off:{gateway} \
             {INTERFACE_NAMES_ARGUMENT}"
        ))
    }
}
