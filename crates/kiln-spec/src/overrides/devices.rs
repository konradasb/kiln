//! Changes to the host side of the devices of a saved VM.

use std::collections::BTreeMap;
use std::path::PathBuf;

use kiln_packet_filter::Destination;
use kiln_units::ByteSize;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{replace, replace_optional};
use crate::error::Step;
use crate::paths::{self, PathField};
use crate::{
    DiskSpec, LayerServerSpec, NetworkBackend, NetworkSpec, PublishedPort, RateLimitSpec,
    SerialOutput, SerialSpec, SpecError, VsockSpec, schema,
};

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
    /// All layers below the overlay that are not part of a snapshot. They replace a saved layer
    /// that was passed as an open file, such as `/dev/fd/N/NAME`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layers: Option<Vec<PathBuf>>,
    /// The disk server for layers, in place of the previous one. The layers from the previous
    /// server keep the names of their images, unless `layers` replaces them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_server: Option<LayerServerSpec>,
    /// All further files of an image that is not `raw`, such as backing files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub referenced_files: Option<Vec<PathBuf>>,
    /// Whether the disk bypasses the page cache of the host. The files of a snapshot on a tmpfs
    /// require `false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direct_io: Option<bool>,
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
    /// The kind of network. The default is `tap` if only `tap` is given, and `user` if only
    /// `socket` is given.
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

impl DiskOverrides {
    /// Changes the files and the rate limits of a disk.
    pub(super) fn apply_to(&self, disk: &mut DiskSpec) -> Result<(), SpecError> {
        let of_overlay = [
            ("overlay", self.overlay.is_some()),
            ("temporary_overlay", self.temporary_overlay.is_some()),
            ("layers", self.layers.is_some()),
            ("layer_server", self.layer_server.is_some()),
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
        if let Some(server) = &self.layer_server {
            disk.set_layer_server(server.clone());
        }
        replace(&mut disk.layers, self.layers.as_ref());
        replace(&mut disk.referenced_files, self.referenced_files.as_ref());
        replace(&mut disk.direct_io, self.direct_io.as_ref());
        replace_optional(&mut disk.rate_limit, self.rate_limit.as_ref());
        replace_optional(&mut disk.rate_limit_group, self.rate_limit_group.as_ref());
        Ok(())
    }
}

impl NetworkOverrides {
    /// Changes the backend, the side that serves the queues, the network policy, the published
    /// ports and the rate limits of a card.
    /// The MAC address remains.
    pub(super) fn apply_to(&self, card: &mut NetworkSpec) {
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
    pub(super) fn apply_to(&self, spec: &mut VsockSpec) {
        replace(&mut spec.cid, self.cid.as_ref());
        replace_optional(&mut spec.socket, self.socket.as_ref());
        replace(&mut spec.host_ports, self.host_ports.as_ref());
    }

    /// Returns all paths with the locations of their fields.
    pub(super) fn paths_mut(&mut self) -> impl Iterator<Item = PathField<'_>> {
        let ports = self.host_ports.iter_mut().flatten();
        let ports = ports.map(|(port, path)| (vec![Step::Field(port.to_string().into())], path));
        paths::optional([("socket", &mut self.socket)]).chain(paths::within("host_ports", ports))
    }
}

impl SerialOverrides {
    /// Changes the destination of the output.
    pub(super) fn apply_to(&self, spec: &mut SerialSpec) {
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
