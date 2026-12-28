//! Changes to the spec of a saved VM in a restore.
//!
//! The types contain only settings that are not visible to the guest, and the CID, whose change is
//! announced to the guest. A guest driver has already read all other settings, and does not expect
//! changes. Users therefore never have to edit a snapshot, and cannot make a guest fail with an
//! override.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use kiln_packet_filter::Destination;
use kiln_units::ByteSize;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::Step;
use crate::paths::{self, PathField};
use crate::reader::{UnknownFields, read_value};
use crate::{
    BalloonOverrides, BootSpec, DiskSpec, HugePages, LifecycleSpec, MemorySpec, Metadata,
    NetworkBackend, NetworkSpec, OnPanic, OnReboot, OnStop, PmemOverrides, PublishedPort,
    RateLimitSpec, SerialOutput, SerialSpec, ShareOverrides, SpecError, VhostUserOverrides, VmSpec,
    VsockSpec, schema,
};

/// Host resources that differ from those of the saved VM. The fields are those of the spec whose
/// change is invisible to the guest. Devices are keyed by ID.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpecOverrides {
    /// The name of the VM.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The boot images for when the VM starts again.
    #[serde(skip_serializing_if = "is_default")]
    pub boot: BootOverrides,
    /// The settings of guest memory.
    #[serde(skip_serializing_if = "is_default")]
    pub memory: MemoryOverrides,
    /// The balloon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balloon: Option<BalloonOverrides>,
    /// The I/O threads.
    #[serde(skip_serializing_if = "is_default")]
    pub io: IoOverrides,
    /// The disks, keyed by ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub disks: BTreeMap<String, DiskOverrides>,
    /// The network cards, keyed by ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub networks: BTreeMap<String, NetworkOverrides>,
    /// The shared host directories, keyed by tag.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub shares: BTreeMap<String, ShareOverrides>,
    /// The vhost-user devices, keyed by ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub vhost_user: BTreeMap<String, VhostUserOverrides>,
    /// The pmem devices, keyed by ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub pmem: BTreeMap<String, PmemOverrides>,
    /// The vsock device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vsock: Option<VsockOverrides>,
    /// The serial port.
    #[serde(skip_serializing_if = "is_default")]
    pub serial: SerialOverrides,
    /// The reactions to lifecycle events of the VM.
    #[serde(skip_serializing_if = "is_default")]
    pub lifecycle: LifecycleOverrides,
    /// Shared rate limits, keyed by name. They are added to those of the saved VM, or replace the
    /// ones with the same name. An empty limit limits nothing.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub rate_limits: BTreeMap<String, RateLimitSpec>,
    /// The metadata document, replacing that of the saved VM.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Metadata>,
}

/// Changed paths of the boot images, which are used when the VM starts again.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BootOverrides {
    /// The path of the kernel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kernel: Option<PathBuf>,
    /// The path of the UEFI firmware.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub firmware: Option<PathBuf>,
    /// The path of the initramfs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initramfs: Option<PathBuf>,
}

/// Changed settings of guest memory.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryOverrides {
    /// Whether to track changes to memory from now on, so that snapshots can be incremental to the
    /// one that the VM is restored from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_changes: Option<bool>,
    /// The pages of the host that contain the memory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub huge_pages: Option<HugePages>,
    /// Whether the host allocates all memory before the guest runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefault: Option<bool>,
}

/// Changed settings of the I/O threads.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct IoOverrides {
    /// The number of threads that serve device queues.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 64))]
    pub workers: Option<u32>,
}

/// The changed host side of a disk.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DiskOverrides {
    /// The path of the image or block device, or of the socket of the disk server. The size and the
    /// contents of the disk must be the same as at the time of the snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// The path of the overlay. If the snapshot contains the disk, this is a new overlay.
    /// Otherwise, the file must be the overlay of the saved VM, or a copy, with the contents from
    /// the time of the snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlay: Option<PathBuf>,
    /// The directory for a new temporary overlay. The snapshot must contain the disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temporary_overlay: Option<PathBuf>,
    /// All layers below the overlay that are not part of a snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layers: Option<Vec<PathBuf>>,
    /// All further files of an image that is not `raw`, such as backing files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub referenced_files: Option<Vec<PathBuf>>,
    /// The rate limit of the disk. An empty limit removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimitSpec>,
    /// The name of the entry of `rate_limits` that the disk shares with other devices.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_group: Option<String>,
}

/// The changed host side of a network card.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkOverrides {
    /// The kind of network. The default is `tap` if only `tap` is given, and `user` if only `socket`
    /// is given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<NetworkBackend>,
    /// The name of the tap device. Its MTU must be the same as before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
    /// Whether the host kernel serves the queues, with vhost-net. A new `backend` other than `tap`
    /// disables it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vhost: Option<bool>,
    /// The destinations that the guest may reach.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<String>>")]
    pub reach: Option<Vec<Destination>>,
    /// The Unix socket of a running `passt`, for the backend `user`. It replaces the published
    /// ports. With `backend = "user"` and without a socket, Kiln starts `passt`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket: Option<PathBuf>,
    /// The published ports of a `user` network, replacing all previous ones.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<String>>")]
    pub ports: Option<Vec<PublishedPort>>,
    /// The rate limit for frames to the guest. An empty limit removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receive_rate_limit: Option<RateLimitSpec>,
    /// The rate limit for frames from the guest. An empty limit removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_rate_limit: Option<RateLimitSpec>,
    /// The name of the entry of `rate_limits` that the card shares with other devices.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_group: Option<String>,
}

/// The changed host side of the vsock device.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VsockOverrides {
    /// The CID of the guest. The guest is notified of the change.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 3, max = 4_294_967_294_u32))]
    pub cid: Option<u32>,
    /// The path of the Unix socket for connections to the guest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket: Option<PathBuf>,
    /// The host sockets that the guest can connect to, keyed by port, replacing all previous ones.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_ports: Option<BTreeMap<u32, PathBuf>>,
}

/// The changed destination of a serial port's output. An `output` replaces all settings of the
/// saved VM.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SerialOverrides {
    /// The destination of the guest's output.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<SerialOutput>,
    /// The path of the file or FIFO.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// How much of the newest output a file keeps.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "schema::size")]
    pub keep: Option<ByteSize>,
    /// The rate limit of the guest's output.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimitSpec>,
}

/// Changed reactions to lifecycle events of a VM.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LifecycleOverrides {
    /// What the process does after the VM has stopped. The default is `stay`, regardless of the
    /// saved VM.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_stop: Option<OnStop>,
    /// The reaction to a reboot of the guest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_reboot: Option<OnReboot>,
    /// The reaction to a panic of the guest kernel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_panic: Option<OnPanic>,
    /// The file for a crash dump when the guest kernel panics.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panic_dump: Option<PathBuf>,
    /// Whether the VM can be forked while it runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forkable: Option<bool>,
    /// Time limit for a graceful shutdown, in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shutdown_timeout_ms: Option<NonZeroU32>,
}

impl SpecOverrides {
    /// Converts a JSON value to overrides.
    ///
    /// # Errors
    ///
    /// Fails for an unknown field, for a field that is visible to the guest, and for an invalid
    /// value.
    pub fn from_value(value: Value) -> Result<Self, SpecError> {
        read_value(value, UnknownFields::Refuse)
    }

    /// Resolves relative paths against a directory.
    pub fn resolve_paths(&mut self, directory: &Path) {
        paths::resolve(self.paths_mut(), directory);
    }

    /// Checks that all paths are absolute.
    ///
    /// # Errors
    ///
    /// Fails for the first relative path.
    pub fn require_absolute_paths(&self) -> Result<(), SpecError> {
        paths::require_absolute(self.clone().paths_mut())
    }

    /// Applies the overrides to the spec of a saved VM. The caller must validate the result with
    /// [`VmSpec::validate`].
    ///
    /// # Errors
    ///
    /// Fails if a device does not exist in the saved VM, or if the saved spec contains a file
    /// descriptor that the overrides do not replace.
    pub fn apply_to(&self, spec: &mut VmSpec) -> Result<(), SpecError> {
        // The complete pattern causes a compile error for each new field, so a new override cannot
        // be ignored.
        let Self {
            name,
            boot,
            memory,
            balloon,
            io,
            disks,
            networks,
            shares,
            vhost_user,
            pmem,
            vsock,
            serial,
            lifecycle,
            rate_limits,
            metadata,
        } = self;
        // The saved numbers are no longer valid, and can now refer to other files, even to those of
        // the overrides.
        spec.clear_descriptors();
        replace_optional(&mut spec.name, name.as_ref());
        boot.apply_to(&mut spec.boot);
        memory.apply_to(&mut spec.memory);
        if let Some(balloon) = balloon {
            let known = known_device(spec.balloon.as_mut(), "balloon")?;
            replace(&mut known.size, balloon.size.as_ref());
        }
        replace(&mut spec.io.workers, io.workers.as_ref());
        for (id, disk) in disks {
            let known = spec.disks.iter_mut().map(|disk| (disk.id.clone(), disk));
            let applied = disk.apply_to(find(known, "disks", id)?);
            applied.map_err(|error| error.within_field(id).within_field("disks"))?;
        }
        for (id, network) in networks {
            let known = spec.networks.iter_mut().map(|card| (card.id.clone(), card));
            network.apply_to(find(known, "networks", id)?);
        }
        for (tag, share) in shares {
            let known = spec.shares.iter_mut();
            let known = known.map(|share| (share.tag.clone(), share));
            share.apply_to(find(known, "shares", tag)?);
        }
        for (id, device) in vhost_user {
            let known = spec.vhost_user.iter_mut();
            let known = known.map(|device| (device.id.clone(), device));
            device.apply_to(find(known, "vhost_user", id)?);
        }
        for (id, device) in pmem {
            let known = spec.pmem.iter_mut();
            let known = known.map(|device| (device.id.clone(), device));
            device.apply_to(find(known, "pmem", id)?);
        }
        if let Some(vsock) = vsock {
            vsock.apply_to(known_device(spec.vsock.as_mut(), "vsock")?);
        }
        serial.apply_to(&mut spec.serial);
        lifecycle.apply_to(&mut spec.lifecycle);
        spec.rate_limits.extend(rate_limits.clone());
        replace_optional(&mut spec.metadata, metadata.as_ref());
        spec.require_replacements()
    }

    /// Returns all paths with the locations of their fields.
    pub(crate) fn paths_mut(&mut self) -> Vec<PathField<'_>> {
        let Self {
            name: _,
            boot,
            memory: _,
            balloon: _,
            io: _,
            disks,
            networks,
            shares,
            vhost_user,
            pmem,
            vsock,
            serial,
            lifecycle,
            rate_limits: _,
            metadata: _,
        } = self;
        let boot = [
            ("kernel", &mut boot.kernel),
            ("firmware", &mut boot.firmware),
            ("initramfs", &mut boot.initramfs),
        ];
        let boot = paths::within("boot", paths::optional(boot));
        let disks = disks.iter_mut().flat_map(|(id, disk)| {
            let fields = [
                ("path", &mut disk.path),
                ("overlay", &mut disk.overlay),
                ("temporary_overlay", &mut disk.temporary_overlay),
            ];
            let layers = disk.layers.as_deref_mut().unwrap_or_default();
            let layers = paths::list("layers", layers);
            let referenced = disk.referenced_files.as_deref_mut().unwrap_or_default();
            let referenced = paths::list("referenced_files", referenced);
            let fields = paths::optional(fields).chain(layers).chain(referenced);
            paths::within(id.clone(), fields)
        });
        let networks = networks.iter_mut().flat_map(|(id, card)| {
            paths::within(id.clone(), paths::optional([("socket", &mut card.socket)]))
        });
        let shares = shares.iter_mut().flat_map(|(tag, share)| {
            paths::within(tag.clone(), paths::optional([("path", &mut share.path)]))
        });
        let vhost_user = vhost_user.iter_mut().flat_map(|(id, device)| {
            paths::within(
                id.clone(),
                paths::optional([("socket", &mut device.socket)]),
            )
        });
        let pmem = pmem.iter_mut().flat_map(|(id, device)| {
            paths::within(id.clone(), paths::optional([("path", &mut device.path)]))
        });
        let vsock = vsock.iter_mut().flat_map(VsockOverrides::paths_mut);
        let serial = paths::optional([("path", &mut serial.path)]);
        let lifecycle = paths::optional([("panic_dump", &mut lifecycle.panic_dump)]);
        boot.chain(paths::within("disks", disks))
            .chain(paths::within("networks", networks))
            .chain(paths::within("shares", shares))
            .chain(paths::within("vhost_user", vhost_user))
            .chain(paths::within("pmem", pmem))
            .chain(paths::within("vsock", vsock))
            .chain(paths::within("serial", serial))
            .chain(paths::within("lifecycle", lifecycle))
            .collect()
    }
}

impl BootOverrides {
    /// Changes the paths of the boot images.
    fn apply_to(&self, spec: &mut BootSpec) {
        replace_optional(&mut spec.kernel, self.kernel.as_ref());
        replace_optional(&mut spec.firmware, self.firmware.as_ref());
        replace_optional(&mut spec.initramfs, self.initramfs.as_ref());
    }
}

impl MemoryOverrides {
    /// Changes the settings of guest memory.
    fn apply_to(&self, spec: &mut MemorySpec) {
        replace(&mut spec.track_changes, self.track_changes.as_ref());
        replace(&mut spec.huge_pages, self.huge_pages.as_ref());
        replace(&mut spec.prefault, self.prefault.as_ref());
    }
}

impl LifecycleOverrides {
    /// Changes the reactions to lifecycle events.
    fn apply_to(&self, spec: &mut LifecycleSpec) {
        replace_optional(&mut spec.on_stop, self.on_stop.as_ref());
        replace(&mut spec.on_reboot, self.on_reboot.as_ref());
        replace(&mut spec.on_panic, self.on_panic.as_ref());
        replace_optional(&mut spec.panic_dump, self.panic_dump.as_ref());
        replace(&mut spec.forkable, self.forkable.as_ref());
        replace(
            &mut spec.shutdown_timeout_ms,
            self.shutdown_timeout_ms.as_ref(),
        );
    }
}

impl DiskOverrides {
    /// Changes the files and the rate limits of a disk.
    fn apply_to(&self, disk: &mut DiskSpec) -> Result<(), SpecError> {
        let of_overlay = [
            ("overlay", self.overlay.is_some()),
            ("temporary_overlay", self.temporary_overlay.is_some()),
            ("layers", self.layers.is_some()),
        ];
        let given = of_overlay.into_iter().find(|(_, is_given)| *is_given);
        if let Some((name, _)) = given.filter(|_| !disk.has_overlay()) {
            let error = SpecError::invalid("the saved VM has no overlay for this disk");
            return Err(error.within_field(name));
        }
        replace(&mut disk.path, self.path.as_ref());
        // The overlay types are mutually exclusive. The validation of the spec detects overrides
        // with both.
        if self.overlay.is_some() || self.temporary_overlay.is_some() {
            disk.overlay.clone_from(&self.overlay);
            disk.temporary_overlay.clone_from(&self.temporary_overlay);
        }
        replace(&mut disk.layers, self.layers.as_ref());
        replace(&mut disk.referenced_files, self.referenced_files.as_ref());
        replace_optional(&mut disk.rate_limit, self.rate_limit.as_ref());
        replace_optional(&mut disk.rate_limit_group, self.rate_limit_group.as_ref());
        Ok(())
    }
}

impl NetworkOverrides {
    /// Changes the backend, the side that serves the queues, the network policy, the published ports
    /// and the rate limits of a card.
    /// The MAC address remains.
    fn apply_to(&self, card: &mut NetworkSpec) {
        let new = self
            .backend
            .or(self.tap.as_ref().map(|_| NetworkBackend::Tap))
            .or(self.socket.as_ref().map(|_| NetworkBackend::User));
        if let Some(new) = new {
            card.backend = new;
            card.tap.clone_from(&self.tap);
            card.socket.clone_from(&self.socket);
            if new != NetworkBackend::User || self.socket.is_some() {
                card.ports.clear();
            }
            card.vhost &= new == NetworkBackend::Tap;
        }
        replace(&mut card.vhost, self.vhost.as_ref());
        replace(&mut card.ports, self.ports.as_ref());
        replace_optional(&mut card.reach, self.reach.as_ref());
        replace_optional(
            &mut card.receive_rate_limit,
            self.receive_rate_limit.as_ref(),
        );
        replace_optional(&mut card.send_rate_limit, self.send_rate_limit.as_ref());
        replace_optional(&mut card.rate_limit_group, self.rate_limit_group.as_ref());
    }
}

impl VsockOverrides {
    /// Changes the CID and the sockets of the host.
    fn apply_to(&self, spec: &mut VsockSpec) {
        replace(&mut spec.cid, self.cid.as_ref());
        replace_optional(&mut spec.socket, self.socket.as_ref());
        replace(&mut spec.host_ports, self.host_ports.as_ref());
    }

    /// Returns all paths with the locations of their fields.
    fn paths_mut(&mut self) -> impl Iterator<Item = PathField<'_>> {
        let ports = self.host_ports.iter_mut().flatten();
        let ports = ports.map(|(port, path)| (vec![Step::Field(port.to_string().into())], path));
        paths::optional([("socket", &mut self.socket)]).chain(paths::within("host_ports", ports))
    }
}

impl SerialOverrides {
    /// Changes the destination of the output.
    fn apply_to(&self, spec: &mut SerialSpec) {
        if let Some(output) = self.output {
            *spec = SerialSpec {
                output,
                ..SerialSpec::default()
            };
        }
        replace_optional(&mut spec.path, self.path.as_ref());
        replace_optional(&mut spec.keep, self.keep.as_ref());
        replace_optional(&mut spec.rate_limit, self.rate_limit.as_ref());
    }
}

/// Replaces a value if a new one is set.
fn replace<T: Clone>(old: &mut T, new: Option<&T>) {
    if let Some(new) = new {
        old.clone_from(new);
    }
}

/// Replaces an optional value if a new one is set.
fn replace_optional<T: Clone>(old: &mut Option<T>, new: Option<&T>) {
    if new.is_some() {
        *old = new.cloned();
    }
}

/// Returns a device that a VM has at most once.
fn known_device<'a, T>(device: Option<&'a mut T>, name: &str) -> Result<&'a mut T, SpecError> {
    device.ok_or_else(|| {
        SpecError::invalid("the saved VM does not have this device").within_field(name)
    })
}

/// Finds a device by its ID in the devices of a type.
fn find<T>(
    known: impl Iterator<Item = (Option<String>, T)>,
    kind: &str,
    id: &str,
) -> Result<T, SpecError> {
    let mut ids = Vec::new();
    for (known, device) in known {
        let known = known.unwrap_or_default();
        if known == id {
            return Ok(device);
        }
        ids.push(format!("`{known}`"));
    }
    let problem = if ids.is_empty() {
        format!("the saved VM has no {kind}")
    } else {
        format!("the saved VM has only {}", ids.join(", "))
    };
    Err(SpecError::invalid(problem)
        .within_field(id)
        .within_field(kind))
}

/// Returns whether all fields have their default values.
pub(crate) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[cfg(test)]
mod tests;
