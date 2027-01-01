//! The complete spec, and the settings that do not belong to a device.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Problem, Step};
use crate::host_resources::{HostPath, HostUse};
use crate::paths::{self, PathField};
use crate::reader::{UnknownFields, read_json, read_value};
use crate::{
    BalloonSpec, BootSpec, CpuSpec, DeadlineSpec, DiskSpec, HostDeviceSpec, MemorySpec, Metadata,
    NetworkSpec, PmemSpec, RateLimitSpec, SerialSpec, ShareSpec, SpecError, VhostUserSpec,
    VsockSpec, entry_limits, metadata, schema,
};

/// The description of a virtual machine.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VmSpec {
    /// The name of the VM: at most 63 letters, digits, `-`, `_` and `.`. The default is a generated
    /// name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The boot images and the kernel command line.
    #[serde(default)]
    #[schemars(required)]
    pub boot: BootSpec,
    /// The vCPUs.
    #[serde(default)]
    pub cpu: CpuSpec,
    /// The memory.
    #[serde(default)]
    pub memory: MemorySpec,
    /// The balloon, through which the guest returns memory to the host. Without it, the guest
    /// returns none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balloon: Option<BalloonSpec>,
    /// The I/O threads.
    #[serde(default)]
    pub io: IoSpec,
    /// The disks. The first is `/dev/vda` in Linux.
    #[serde(default, deserialize_with = "entry_limits::disks")]
    pub disks: Vec<DiskSpec>,
    /// The network cards.
    #[serde(default, deserialize_with = "entry_limits::networks")]
    pub networks: Vec<NetworkSpec>,
    /// The shared host directories, which the guest mounts over virtio-fs.
    #[serde(
        default,
        deserialize_with = "entry_limits::shares",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub shares: Vec<ShareSpec>,
    /// The virtio devices that other processes implement, over the vhost-user protocol.
    #[serde(
        default,
        deserialize_with = "entry_limits::vhost_user",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub vhost_user: Vec<VhostUserSpec>,
    /// The images that the guest accesses as persistent memory, over virtio-pmem.
    #[serde(
        default,
        deserialize_with = "entry_limits::pmem",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub pmem: Vec<PmemSpec>,
    /// The PCI devices of the host that the guest uses with its own drivers.
    #[serde(
        default,
        deserialize_with = "entry_limits::host_devices",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub host_devices: Vec<HostDeviceSpec>,
    /// The vsock device, for connections between the guest and programs on the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vsock: Option<VsockSpec>,
    /// The serial port, which is the console.
    #[serde(default)]
    pub serial: SerialSpec,
    /// The reactions to lifecycle events of the VM.
    #[serde(default)]
    pub lifecycle: LifecycleSpec,
    /// Shared rate limits, keyed by the name that devices give in `rate_limit_group`.
    #[serde(
        default,
        deserialize_with = "entry_limits::rate_limits",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub rate_limits: BTreeMap<String, RateLimitSpec>,
    /// The document that the guest can read over HTTP at 169.254.169.254: any JSON object of at
    /// most 64 KiB. It can be empty, and be set while the VM runs. Without this, Kiln serves
    /// nothing at that address.
    #[serde(
        default,
        deserialize_with = "metadata::within_limit",
        skip_serializing_if = "Option::is_none"
    )]
    pub metadata: Option<Metadata>,
}

/// Settings of the I/O threads.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct IoSpec {
    /// The number of threads that serve device queues.
    #[schemars(range(min = 1, max = 64))]
    pub workers: u32,
}

impl Default for IoSpec {
    fn default() -> Self {
        Self { workers: 1 }
    }
}

/// Reactions to lifecycle events of a VM.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LifecycleSpec {
    /// What the process does after the VM has stopped. The default is `exit` for `kiln run` and
    /// `stay` otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_stop: Option<OnStop>,
    /// The reaction to a reboot of the guest.
    pub on_reboot: OnReboot,
    /// The reaction to a panic of the guest kernel. Kiln learns of it if the kernel has a driver
    /// for the pvpanic device.
    pub on_panic: OnPanic,
    /// The file for a crash dump when the guest kernel panics: an ELF core file for debuggers such
    /// as `crash` and `drgn`. Kiln creates the file with the VM. It stays empty until the first
    /// panic, and always contains the dump of the last one. The dump contains all secrets in the
    /// memory of the guest.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::CREATE_FILE]))]
    pub panic_dump: Option<PathBuf>,
    /// The directory for a snapshot of the VM when the guest kernel panics. Kiln creates the files
    /// with the VM. They stay empty until the first panic, and later panics do not replace the
    /// snapshot. It contains the memory and all disks with an overlay, and can be restored like any
    /// other. It cannot be combined with `panic_dump`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::CREATE_DIRECTORY]))]
    pub panic_snapshot: Option<PathBuf>,
    /// Whether the VM can be forked while it runs. The seccomp filter of a forkable VM allows more
    /// system calls, which a compromised process could also use.
    pub forkable: bool,
    /// Whether devices, such as disks and network cards, can be added and removed while the VM
    /// runs. The guest then has 31 hotplug slots, and the seccomp filter allows more system calls,
    /// as with `forkable`.
    pub hotplug: bool,
    /// Time limit for a graceful shutdown, in milliseconds. It applies when the process of the VM
    /// receives a signal such as `SIGTERM`, and to `kiln stop`. The VM is then killed.
    pub shutdown_timeout_ms: NonZeroU32,
    /// The deadline at which Kiln pauses or kills the VM, unless a client extends it before. It
    /// holds without any client, so it also limits a VM that nobody controls any more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadline: Option<DeadlineSpec>,
}

impl Default for LifecycleSpec {
    fn default() -> Self {
        Self {
            on_stop: None,
            on_reboot: OnReboot::default(),
            on_panic: OnPanic::default(),
            panic_dump: None,
            panic_snapshot: None,
            forkable: false,
            hotplug: false,
            shutdown_timeout_ms: const { NonZeroU32::new(10_000).unwrap() },
            deadline: None,
        }
    }
}

impl LifecycleSpec {
    /// Returns the time limit for a graceful shutdown.
    #[must_use]
    pub fn shutdown_timeout(&self) -> Duration {
        Duration::from_millis(self.shutdown_timeout_ms.get().into())
    }
}

/// What the process of a VM does after the VM has stopped, for any reason.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OnStop {
    /// The process exits. Its exit code and last message give the reason.
    Exit,
    /// The process continues to serve the API, which gives the reason, until the VM is deleted.
    Stay,
}

/// The reaction to a reboot of the guest.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OnReboot {
    /// The VM stops. By default, a kernel panic also causes a reboot.
    #[default]
    Stop,
    /// The VM continues to run, and the guest boots again.
    Restart,
}

/// The reaction to a panic of the guest kernel.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OnPanic {
    /// The guest continues. Its kernel can save a crash dump, and then reboots or halts. The VM of
    /// a halted guest keeps running.
    #[default]
    Continue,
    /// The VM stops at once.
    Stop,
}

impl VmSpec {
    /// Parses a spec from TOML.
    ///
    /// # Errors
    ///
    /// Fails if the text is not valid TOML, or contains an unknown field or an invalid value.
    pub fn from_toml(text: &str) -> Result<Self, SpecError> {
        let value = toml::from_str(text).map_err(|error: toml::de::Error| {
            let start = error.span().map_or(0, |span| span.start);
            SpecError::new(Problem::Syntax {
                message: format!("{} at {}", error.message(), position_in(text, start)),
            })
        })?;
        Self::from_value(value)
    }

    /// Parses a spec from JSON.
    ///
    /// # Errors
    ///
    /// Fails if the text is not valid JSON, or contains an unknown field or an invalid value.
    pub fn from_json(text: &str) -> Result<Self, SpecError> {
        read_json(text.as_bytes(), UnknownFields::Refuse)
    }

    /// Converts a JSON value to a spec.
    ///
    /// # Errors
    ///
    /// Fails if the value contains an unknown field or an invalid value.
    pub fn from_value(value: Value) -> Result<Self, SpecError> {
        read_value(value, UnknownFields::Refuse)
    }

    /// Returns the JSON Schema of a spec.
    #[must_use]
    pub fn json_schema() -> Value {
        schema::of_spec()
    }

    /// Resolves relative paths against a directory, which is the directory of the spec file.
    pub fn resolve_paths(&mut self, directory: &Path) {
        paths::resolve(self.paths_mut(), directory);
    }

    /// Returns all paths with the locations of their fields.
    pub(crate) fn paths_mut(&mut self) -> impl Iterator<Item = PathField<'_>> {
        self.host_paths_mut().map(|path| path.field)
    }

    /// Returns all paths with the locations of their fields and the uses of the files.
    pub(crate) fn host_paths_mut(&mut self) -> impl Iterator<Item = HostPath<'_>> {
        // The complete pattern causes a compile error for each new field, so a new path cannot be
        // forgotten.
        let Self {
            name: _,
            boot,
            cpu: _,
            memory: _,
            balloon: _,
            io: _,
            disks,
            networks,
            shares,
            vhost_user,
            pmem,
            host_devices: _,
            vsock,
            serial,
            lifecycle,
            rate_limits: _,
            metadata: _,
        } = self;
        let disks = disks.iter_mut().enumerate();
        let disks =
            disks.flat_map(|(position, disk)| paths::within_entry(position, disk.host_paths_mut()));
        let networks = networks.iter_mut().enumerate();
        let networks = networks.flat_map(|(position, card)| {
            let socket = paths::optional([("socket", &mut card.socket)]);
            paths::within_entry(position, HostUse::CONNECT.of(socket))
        });
        let shares = shares.iter_mut().enumerate();
        let shares = shares.map(|(position, share)| {
            let usage = if share.read_only {
                HostUse::READ_DIRECTORY
            } else {
                HostUse::WRITE_DIRECTORY
            };
            let field = in_entry(position, "path", &mut share.path);
            HostPath { field, usage }
        });
        let vhost_user = vhost_user.iter_mut().enumerate();
        let vhost_user =
            vhost_user.map(|(position, device)| in_entry(position, "socket", &mut device.socket));
        let pmem = pmem.iter_mut().enumerate().map(|(position, device)| {
            let usage = if device.read_only {
                HostUse::READ_FILE
            } else {
                HostUse::WRITE_FILE
            };
            let field = in_entry(position, "path", &mut device.path);
            HostPath { field, usage }
        });
        let vsock = vsock.iter_mut().flat_map(VsockSpec::host_paths_mut);
        paths::within("boot", boot.host_paths_mut())
            .chain(paths::within("serial", serial.host_paths_mut()))
            .chain(paths::within("disks", disks))
            .chain(paths::within("networks", networks))
            .chain(paths::within("shares", shares))
            .chain(paths::within("vhost_user", HostUse::CONNECT.of(vhost_user)))
            .chain(paths::within("pmem", pmem))
            .chain(paths::within("vsock", vsock))
            .chain(paths::within("lifecycle", lifecycle.host_paths_mut()))
    }
}

impl LifecycleSpec {
    /// Returns all paths with the locations of their fields and the uses of the files.
    fn host_paths_mut(&mut self) -> impl Iterator<Item = HostPath<'_>> {
        let dump = paths::optional([("panic_dump", &mut self.panic_dump)]);
        let snapshot = paths::optional([("panic_snapshot", &mut self.panic_snapshot)]);
        let dump = HostUse::CREATE_FILE.of(dump);
        dump.chain(HostUse::CREATE_DIRECTORY.of(snapshot))
    }
}

/// Returns the path in a field of a list entry.
fn in_entry<'spec>(
    position: usize,
    name: &'static str,
    path: &'spec mut PathBuf,
) -> PathField<'spec> {
    (vec![Step::Entry(position), Step::Field(name.into())], path)
}
/// Returns the position of a byte in a text, in the words of `serde_json`.
fn position_in(text: &str, offset: usize) -> String {
    let before = text.get(..offset).unwrap_or(text);
    let line = before.matches('\n').count().saturating_add(1);
    let beginning = before.rsplit('\n').next().unwrap_or_default();
    let column = beginning.chars().count().saturating_add(1);
    format!("line {line} column {column}")
}
