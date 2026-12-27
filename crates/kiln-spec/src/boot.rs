//! The boot images and the kernel command line.

use std::net::Ipv4Addr;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{NetworkBackend, NetworkSpec, VmSpec};

/// The default kernel command line. It selects the serial console, a reset method that Kiln
/// supports, and a reboot after a kernel panic.
#[cfg(not(target_arch = "x86_64"))]
const DEFAULT_ARGUMENTS: &str = "console=ttyS0 reboot=k panic=1";

/// The default kernel command line. `pci=noearly` omits a scan of the PCI bus through I/O ports that
/// Kiln does not have. Linux looks for chipsets with errata there, with up to 220 VM exits.
#[cfg(target_arch = "x86_64")]
const DEFAULT_ARGUMENTS: &str = "console=ttyS0 reboot=k panic=1 pci=noearly";

/// The additional arguments for guests with growable memory. The kernels of some distributions leave
/// hotplugged memory offline by default. Linux also uses it for unmovable allocations by default, and
/// could then not return the memory.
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
    /// format `Image`, which can be compressed. Required without `firmware`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kernel: Option<PathBuf>,
    /// UEFI firmware to start instead of a kernel: `CLOUDHV.fd` of EDK2, or
    /// `rust-hypervisor-firmware`. It starts the boot loader of the first bootable disk, which
    /// selects the kernel and its arguments. Only for x86-64.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub firmware: Option<PathBuf>,
    /// The initial RAM filesystem.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initramfs: Option<PathBuf>,
    /// The kernel command line. By default, Kiln generates it from the devices of the VM.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    /// Arguments that are appended to the kernel command line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_arguments: Option<String>,
}

impl VmSpec {
    /// Returns the kernel command line.
    #[must_use]
    pub fn kernel_arguments(&self) -> String {
        let mut arguments = self.boot.arguments.clone().unwrap_or_else(|| {
            let root = self.root_argument();
            let network = self.network_argument().unwrap_or_default();
            let growth = self.memory.room_to_grow().map_or("", |_| GROWTH_ARGUMENTS);
            format!("{DEFAULT_ARGUMENTS}{root}{network}{growth}")
        });
        if let Some(extra) = &self.boot.extra_arguments {
            arguments.push(' ');
            arguments.push_str(extra);
        }
        arguments
    }

    /// Returns the position of the network card whose address Kiln gives to the guest: the first one
    /// with an automatic or a userspace network. All these networks have the same addresses, so the
    /// guest can use only one of them without a configuration of its own.
    #[must_use]
    pub fn position_of_addressed_network(&self) -> Option<usize> {
        let mut networks = self.networks.iter();
        networks.position(|card| card.backend != NetworkBackend::Tap)
    }

    /// Returns the argument for the root filesystem: the first disk, or the first pmem device of a
    /// VM without disks.
    fn root_argument(&self) -> String {
        let disk = self.disks.first();
        let disk = disk.map(|disk| ("vda", disk.read_only));
        let pmem = self.pmem.first();
        let device = disk.or_else(|| pmem.map(|device| ("pmem0", device.read_only)));
        // An initramfs mounts the root filesystem itself.
        let device = device.filter(|_| self.boot.initramfs.is_none());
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
        if self.boot.initramfs.is_some() {
            return None;
        }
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
