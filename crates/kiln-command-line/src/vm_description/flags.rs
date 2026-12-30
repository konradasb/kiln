//! The flags that describe a VM.
//!
//! Each flag sets a field of the spec's document, which is then parsed like a file. Flags and files
//! therefore have the same rules and the same errors.

use clap::Args;
use kiln_error_codes::ErrorCode;
use kiln_spec::VmSpec;
use serde::Serialize;
use serde_json::Value;

use crate::cpu;
use crate::disk_flag::disk_table;
use crate::failure::Failure;
use crate::field_flags::{Field, Fields, child, put};
use crate::network_flag::network_table;

/// The flags that describe a VM.
#[derive(Debug, Default, Args)]
pub(super) struct SpecFlags {
    /// Name of the VM.
    #[arg(long)]
    name: Option<String>,
    /// Kernel image: a vmlinux or a bzImage, or an Image on aarch64.
    #[arg(long, value_name = "FILE")]
    kernel: Option<String>,
    /// UEFI firmware to start instead of a kernel. It starts the boot loader of the disk. Only for
    /// x86-64.
    #[arg(long, value_name = "FILE", conflicts_with = "kernel")]
    firmware: Option<String>,
    /// Initial RAM file system, instead of that in a unified kernel image.
    #[arg(long, value_name = "FILE")]
    initramfs: Option<String>,
    /// Kernel command line, instead of Kiln's default and that in a unified kernel image.
    #[arg(long, allow_hyphen_values = true)]
    arguments: Option<String>,
    /// Arguments to append to the kernel command line.
    #[arg(long, allow_hyphen_values = true, value_name = "ARGUMENTS")]
    extra_arguments: Option<String>,
    /// Number of vCPUs [default: 1].
    #[arg(long, value_name = "COUNT")]
    cpus: Option<u32>,
    /// CPU profile that limits the guest's CPU features, so that the guest can move between hosts:
    /// a level (x86-64-v2, x86-64-v3, x86-64-v4) or a file from `kiln cpu common`.
    #[arg(long, value_name = "LEVEL|FILE")]
    cpu_profile: Option<String>,
    /// Memory size [default: 512MiB].
    #[arg(long, value_name = "SIZE")]
    memory: Option<String>,
    /// Add a disk: a path, or fields such as `path=data.img,read_only=true`. With
    /// `overlay=web.overlay`, guest writes go to that file, and the image stays unchanged. With
    /// `temporary_overlay=/var/tmp`, they go to a file in that directory that is deleted with the
    /// VM. A qcow2 image needs `format=qcow2`, and an overlay or `read_only=true`. Can be repeated.
    #[arg(long = "disk", value_name = "PATH|FIELDS")]
    disks: Vec<Fields>,
    /// Add a network card: a tap device, or fields such as `tap=tap0,mac=02:00:00:00:00:01`.
    /// Without a value, Kiln creates a network, which requires root and Linux. `ports=8080:80`
    /// publishes a guest port through passt, or through gvproxy on macOS, without root.
    /// `reach=internet` blocks private networks, and `reach=github.com+tcp:10.0.0.5:5432` allows
    /// only the listed destinations. Can be repeated.
    #[arg(
        long = "net",
        value_name = "TAP|FIELDS",
        num_args = 0..=1,
        default_missing_value = "backend=automatic"
    )]
    networks: Vec<Fields>,
    /// Share a host directory with the guest: a path, or fields such as
    /// `path=src,read_only=true`. The guest mounts the first directory with
    /// `mount -t virtiofs share0 /mnt`. Can be repeated.
    #[arg(long = "share", value_name = "PATH|FIELDS")]
    shares: Vec<Fields>,
    /// Add a virtio device that another process implements over vhost-user, such as
    /// `type=block,socket=disk.sock`. The process must already listen on the socket. Can be
    /// repeated.
    #[arg(long = "vhost-user", value_name = "FIELDS")]
    vhost_user: Vec<Fields>,
    /// Add an image that the guest accesses as persistent memory, `/dev/pmem0`: a path, or fields
    /// such as `path=tools.ext4,read_only=true`. Can be repeated.
    #[arg(long, value_name = "PATH|FIELDS")]
    pmem: Vec<Fields>,
    /// Pass a PCI device of the host through to the guest: its address, such as `0000:01:00.0`, or
    /// fields such as `address=01:00.0,id=nic`. The device must be bound to `vfio-pci`. Can be
    /// repeated.
    #[arg(long = "host-device", value_name = "ADDRESS|FIELDS")]
    host_devices: Vec<Fields>,
    /// Add a vsock device: the path of the Unix socket on the host, or fields such as
    /// `socket=vm.sock,cid=3`.
    #[arg(long, value_name = "PATH|FIELDS")]
    vsock: Option<Fields>,
    /// Destination of the serial console: terminal, none, or fields such as
    /// `output=file,path=console.log`.
    #[arg(long, value_name = "OUTPUT|FIELDS")]
    serial: Option<Fields>,
    /// Set any field of the spec, such as `cpu.performance_counters=true`. A valid JSON value is
    /// parsed as JSON, any other is a string. Can be repeated.
    #[arg(long = "set", value_name = "FIELD=VALUE")]
    settings: Vec<Field>,
}

impl SpecFlags {
    /// Returns `spec` with the changes of the flags.
    pub(super) fn put_over(&self, spec: VmSpec) -> Result<VmSpec, Failure> {
        let mut document = to_value(spec)?;
        let texts = [
            (&["name"][..], &self.name),
            (&["boot", "kernel"], &self.kernel),
            (&["boot", "firmware"], &self.firmware),
            (&["boot", "initramfs"], &self.initramfs),
            (&["boot", "arguments"], &self.arguments),
            (&["boot", "extra_arguments"], &self.extra_arguments),
            (&["memory", "size"], &self.memory),
        ];
        for (path, text) in texts {
            if let Some(text) = text {
                put(&mut document, path, text.as_str().into());
            }
        }
        if let Some(count) = self.cpus {
            put(&mut document, &["cpu", "count"], count.into());
        }
        if let Some(profile) = &self.cpu_profile {
            let profile = cpu::named(profile)?;
            put(&mut document, &["cpu", "profile"], to_value(profile)?);
        }
        let disks = self.disks.iter().map(disk_table);
        let networks = self.networks.iter().map(network_table);
        let shares = self.shares.iter().map(|share| share.to_table("path"));
        let vhost_user = self.vhost_user.iter();
        let vhost_user = vhost_user.map(|device| device.to_table("socket"));
        let pmem = self.pmem.iter().map(|device| device.to_table("path"));
        let host_devices = self.host_devices.iter();
        let host_devices = host_devices.map(|device| device.to_table("address"));
        for (list, entries) in [
            ("disks", disks.collect::<Vec<_>>()),
            ("networks", networks.collect()),
            ("shares", shares.collect()),
            ("vhost_user", vhost_user.collect()),
            ("pmem", pmem.collect()),
            ("host_devices", host_devices.collect()),
        ] {
            match child(&mut document, list) {
                Value::Array(list) => list.extend(entries),
                none => *none = entries.into(),
            }
        }
        for (table, main, fields) in [
            ("vsock", "socket", &self.vsock),
            ("serial", "output", &self.serial),
        ] {
            if let Some(fields) = fields {
                fields.put_into(child(&mut document, table), main);
            }
        }
        for Field { path, value } in &self.settings {
            put(&mut document, path, value.clone());
        }
        Ok(VmSpec::from_value(document)?)
    }
}

/// Converts a part of a spec to a document.
fn to_value(part: impl Serialize) -> Result<Value, Failure> {
    serde_json::to_value(part).map_err(|error| Failure {
        code: ErrorCode::Internal,
        detail: format!("cannot serialise the spec: {error}"),
        fix: None,
    })
}

#[cfg(test)]
mod tests;
