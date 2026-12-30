//! The disks, network cards, vsock device and serial port of a VM.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::PathBuf;

use kiln_packet_filter::Destination;
use kiln_units::{ByteSize, MacAddress};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Step;
use crate::host_resources::{HostPath, HostUse};
use crate::overrides::is_default;
use crate::paths::{self, PathField};
use crate::{
    DiskServerSpec, LayerServerSpec, PublishedPort, RateLimitSpec, SpecError, entry_limits, schema,
};

/// A disk.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiskSpec {
    /// The ID of the disk. The default is `disk0` for the first disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The path of the image or block device. With `server`, the path of the Unix socket of the
    /// disk server.
    #[schemars(extend("x-kiln-host-resource" = [HostUse::READ_FILE, HostUse::WRITE_FILE, HostUse::CONNECT]))]
    pub path: PathBuf,
    /// The settings of a disk server, a program that fetches the image on demand while the guest
    /// runs. The guest cannot write to the image, so the disk requires an overlay or `read_only`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<DiskServerSpec>,
    /// The minimum size of a disk with an overlay, which can be larger than its image. The part
    /// beyond the end of the image initially contains zeros. The default is the size of the image.
    /// If the overlay already has a larger disk, for example after a resize, that size applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "schema::size")]
    pub size: Option<ByteSize>,
    /// The path of a file that receives all writes of the guest, while the disk remains unmodified.
    /// VMs with separate overlays can share a disk. A missing or empty file is a new overlay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::CREATE_FILE]))]
    pub overlay: Option<PathBuf>,
    /// The directory for an unnamed overlay that is discarded with the VM, in place of `overlay`.
    /// Flushes are free, because the data does not outlive the VM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::WRITE_DIRECTORY]))]
    pub temporary_overlay: Option<PathBuf>,
    /// Read-only overlays between the disk and `overlay`, the lowest first, which were frozen when
    /// the VM was forked. Any number of VMs can share them. Layers from temporary overlays have no
    /// path and are not listed. `/dev/fd/N/NAME` is a file in an open directory that the client
    /// sends with the request. With `layer_server`, `SOCKET/IMAGE` is an image of this server.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::READ_FILE, HostUse::READ_IMAGE]))]
    pub layers: Vec<PathBuf>,
    /// The disk server for the layers whose path begins with that of its socket. It provides the
    /// file of each layer on demand while the guest runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_server: Option<LayerServerSpec>,
    /// Whether the disk is read-only for the guest.
    #[serde(default)]
    pub read_only: bool,
    /// Whether the disk bypasses the page cache of the host, for its image, its overlay and its
    /// layers. The memory use of the host is then predictable, but repeated reads reach the
    /// storage. The file systems must support direct I/O, which a tmpfs does not. Not available
    /// with a disk server. The size of an image that the guest writes to must be a multiple of the
    /// block size of the storage, at most 4096 bytes.
    #[serde(default, skip_serializing_if = "is_default")]
    pub direct_io: bool,
    /// The number of queues for requests. With several queues, the vCPUs of the guest send requests
    /// in parallel, and the threads of `io.workers` serve them. Linux uses at most one for each
    /// vCPU. All queues share the rate limits.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    #[schemars(range(min = 1, max = 64))]
    pub queues: u32,
    /// The image format. Kiln never guesses the format from the contents. The guest cannot write to
    /// an image that is not `raw`, so the disk requires an overlay or `read_only`.
    #[serde(default)]
    pub format: DiskFormat,
    /// All further files of an image that is not `raw`, such as the backing files of a `qcow2`
    /// image. Kiln opens no file that only the image names. A name in the image selects the file in
    /// this list with the same file name, in any directory.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::READ_FILE]))]
    pub referenced_files: Vec<PathBuf>,
    /// The rate limit of the disk. A flush counts as one operation without bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimitSpec>,
    /// The name of the entry of `rate_limits` that the disk shares with other devices. That limit
    /// applies in addition to `rate_limit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_group: Option<String>,
}

/// The image format of a disk.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiskFormat {
    /// The content of the disk, byte for byte.
    #[default]
    Raw,
    /// The format of QEMU, in version 2 or 3.
    Qcow2,
    /// The format of Virtual PC, older versions of Hyper-V, and Azure.
    Vhd,
    /// The format of Hyper-V.
    Vhdx,
    /// The format of `VMware`.
    Vmdk,
}

/// A network card.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkSpec {
    /// The ID of the card. The default is `net0` for the first card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The host side of the card.
    #[serde(default)]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::CREATE_NETWORK]))]
    pub backend: NetworkBackend,
    /// The name of the tap device, if the backend is `tap`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::USE_TAP]))]
    pub tap: Option<String>,
    /// The MAC address of the card. The default is a generated address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "schema::mac_address")]
    pub mac: Option<MacAddress>,
    /// The number of queue pairs, each with a queue for either direction. With several pairs, the
    /// vCPUs of the guest send and receive in parallel, and the threads of `io.workers` serve them.
    /// Linux uses at most one for each vCPU. Not available for the backend `user`, and a device of
    /// the backend `tap` must have the flag `multi_queue`. All pairs share the rate limits.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    #[schemars(range(min = 1, max = 64))]
    pub queues: u32,
    /// Whether the host kernel serves the queues, with vhost-net. Round trips then take less time,
    /// and the guest sends faster over TCP, but transfers fewer small packets per second.
    /// Requires `/dev/vhost-net` and the backend `tap`. Not available together with rate limits for
    /// the card, `metadata` or `memory.max`.
    #[serde(default)]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::WRITE_FILE]))]
    pub vhost: bool,
    /// The destinations that the guest may reach. Not available for the backend `tap`. An empty
    /// list allows none, and without a list the guest can reach everything. `internet` allows all
    /// addresses outside private networks, `dns` the name server that Kiln gives to the guest,
    /// which `internet` includes. `github.com` and `*.github.com` allow the public addresses of a
    /// domain name and of its subdomains, and looking them up. Any other entry is an address or a
    /// network, such as `10.0.0.0/8`. A protocol and ports can restrict an entry, as in
    /// `tcp:10.0.0.5:5432`. The guest can always answer the host. The list can be changed while the
    /// VM runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<String>>")]
    pub reach: Option<Vec<Destination>>,
    /// The Unix socket of a running `passt` or of another program with the same protocol, if the
    /// backend is `user`. Kiln connects to it once for each start of the VM. The default is a new
    /// `passt` process, which Kiln starts. A socket requires Linux.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::CONNECT]))]
    pub socket: Option<PathBuf>,
    /// The ports of the host that forward to the guest, if the backend is `user`. `8080:80`
    /// forwards port 8080 of the host's loopback address to port 80 of the guest. `0.0.0.0:8080:80`
    /// accepts connections on every IPv4 address of the host, and on macOS also on every IPv6
    /// address. `udp:5353:53` forwards UDP. Not available together with `socket`, because the
    /// program at the socket publishes the ports.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(with = "Vec<String>")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::PUBLISH_PORT]))]
    pub ports: Vec<PublishedPort>,
    /// The rate limit for frames to the guest. The host drops frames if too many are waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receive_rate_limit: Option<RateLimitSpec>,
    /// The rate limit for frames from the guest. Frames over the limit wait in the guest's queue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_rate_limit: Option<RateLimitSpec>,
    /// The name of the entry of `rate_limits` that the card shares with other devices, for both
    /// directions together. That limit applies in addition to those of the card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_group: Option<String>,
}

/// The host side of a network card.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NetworkBackend {
    /// An existing tap device.
    #[default]
    Tap,
    /// A network that Kiln creates, and removes with the VM. The guest can reach whatever the host
    /// can, but no other VM in such a network. Only the host can reach the guest.
    Automatic,
    /// A userspace network stack, `passt`, or `gvproxy` on macOS. Kiln starts it, and it ends with
    /// the VM. On Linux, it can also already run at `socket`. It requires no privileges. The host
    /// reaches only the published `ports` of the guest.
    User,
}

/// Returns the default number of queues.
const fn one() -> u32 {
    1
}

/// Returns whether a number of queues is the default.
#[expect(clippy::trivially_copy_pass_by_ref, reason = "required by serde")]
fn is_one(queues: &u32) -> bool {
    *queues == one()
}

impl Default for NetworkSpec {
    fn default() -> Self {
        Self {
            id: None,
            backend: NetworkBackend::default(),
            tap: None,
            mac: None,
            queues: one(),
            vhost: false,
            reach: None,
            socket: None,
            ports: Vec::new(),
            receive_rate_limit: None,
            send_rate_limit: None,
            rate_limit_group: None,
        }
    }
}

impl NetworkSpec {
    /// The address of a guest in an automatic or a userspace network. It is the same in each.
    pub const GUEST_ADDRESS: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 2);

    /// The address of the default gateway in such a network, which is also the DNS server.
    pub const GATEWAY: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 1);

    /// The prefix length of both addresses.
    pub const PREFIX: u8 = 30;

    /// Returns whether a network policy restricts the guest.
    #[must_use]
    pub fn has_rules(&self) -> bool {
        let reach = self.reach.as_ref();
        reach.is_some_and(|reach| !reach.contains(&Destination::Everything))
    }
}

/// A vsock device, for connections between the guest and programs on the host.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VsockSpec {
    /// The CID of the guest.
    #[schemars(range(min = 3, max = 4_294_967_294_u32))]
    pub cid: u32,
    /// The path of the Unix socket for connections to the guest, which Kiln creates.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(required)]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::LISTEN]))]
    pub socket: Option<PathBuf>,
    /// The host sockets that the guest can connect to, keyed by port.
    #[serde(
        deserialize_with = "entry_limits::host_ports",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::CONNECT]))]
    pub host_ports: BTreeMap<u32, PathBuf>,
}

impl Default for VsockSpec {
    fn default() -> Self {
        Self {
            cid: 3,
            socket: None,
            host_ports: BTreeMap::new(),
        }
    }
}

impl DiskSpec {
    /// Returns a writable disk without an overlay for a file or a block device.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            id: None,
            path: path.into(),
            server: None,
            size: None,
            overlay: None,
            temporary_overlay: None,
            layers: Vec::new(),
            layer_server: None,
            read_only: false,
            direct_io: false,
            queues: one(),
            format: DiskFormat::Raw,
            referenced_files: Vec::new(),
            rate_limit: None,
            rate_limit_group: None,
        }
    }

    /// Returns whether the writes of the guest go to an overlay.
    #[must_use]
    pub fn has_overlay(&self) -> bool {
        self.overlay.is_some() || self.temporary_overlay.is_some()
    }

    /// Checks that all paths are absolute, like [`VmSpec::absolute_descriptors`].
    ///
    /// # Errors
    ///
    /// Fails for the first relative path.
    ///
    /// [`VmSpec::absolute_descriptors`]: crate::VmSpec::absolute_descriptors
    pub fn require_absolute_paths(&self) -> Result<(), SpecError> {
        paths::require_absolute(self.clone().paths_mut())
    }

    /// Returns all paths with the locations of their fields.
    fn paths_mut(&mut self) -> impl Iterator<Item = PathField<'_>> {
        self.host_paths_mut().map(|path| path.field)
    }

    /// Returns all paths with the locations of their fields and the uses of the files.
    pub(crate) fn host_paths_mut(&mut self) -> impl Iterator<Item = HostPath<'_>> {
        let use_of_image = if self.server.is_some() {
            HostUse::CONNECT
        } else if self.read_only || self.has_overlay() {
            HostUse::READ_FILE
        } else {
            HostUse::WRITE_FILE
        };
        let uses_of_layers = self.layers.iter().map(|layer| {
            let is_served = self.served_layer(layer).is_some();
            if is_served {
                HostUse::READ_IMAGE
            } else {
                HostUse::READ_FILE
            }
        });
        let uses_of_layers: Vec<_> = uses_of_layers.collect();
        let path = (vec![Step::Field("path".into())], &mut self.path);
        let overlay = paths::optional([("overlay", &mut self.overlay)]);
        let directory = paths::optional([("temporary_overlay", &mut self.temporary_overlay)]);
        let layers = paths::list("layers", &mut self.layers).zip(uses_of_layers);
        let layers = layers.map(|(field, usage)| HostPath { field, usage });
        let layer_server = self.layer_server.iter_mut();
        let layer_server = layer_server.flat_map(LayerServerSpec::paths_mut);
        let layer_server = paths::within("layer_server", layer_server);
        let referenced_files = paths::list("referenced_files", &mut self.referenced_files);
        use_of_image
            .of([path])
            .chain(HostUse::CREATE_FILE.of(overlay))
            .chain(HostUse::WRITE_DIRECTORY.of(directory))
            .chain(layers)
            .chain(HostUse::CONNECT.of(layer_server))
            .chain(HostUse::READ_FILE.of(referenced_files))
    }
}

impl VsockSpec {
    /// Returns all paths with the locations of their fields and the uses of the files.
    pub(crate) fn host_paths_mut(&mut self) -> impl Iterator<Item = HostPath<'_>> {
        let socket = paths::optional([("socket", &mut self.socket)]);
        let ports = self.host_ports.iter_mut();
        let ports = ports.map(|(port, path)| (vec![Step::Field(port.to_string().into())], path));
        let ports = paths::within("host_ports", ports);
        HostUse::LISTEN.of(socket).chain(HostUse::CONNECT.of(ports))
    }
}

/// The serial port of a VM.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SerialSpec {
    /// The destination of the guest's output.
    #[schemars(extend("x-kiln-host-resource" = [HostUse::USE_TERMINAL]))]
    pub output: SerialOutput,
    /// The path of the file or FIFO, if `output` is `file` or `fifo`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::CREATE_FILE, HostUse::CREATE_FIFO]))]
    pub path: Option<PathBuf>,
    /// How much of the newest output a file keeps. The default is all output, except for the log of
    /// a background VM, which keeps 4 MiB.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "schema::size")]
    pub keep: Option<ByteSize>,
    /// The rate limit of the guest's output, of which only `bandwidth` applies. The guest never
    /// waits: the oldest output over the limit is dropped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimitSpec>,
}

impl SerialSpec {
    /// Returns the path with the location of its field and the use of the file.
    pub(crate) fn host_paths_mut(&mut self) -> impl Iterator<Item = HostPath<'_>> {
        let usage = if self.output == SerialOutput::Fifo {
            HostUse::CREATE_FIFO
        } else {
            HostUse::CREATE_FILE
        };
        usage.of(paths::optional([("path", &mut self.path)]))
    }
}

/// The destination of a serial port's output.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SerialOutput {
    /// The standard output of Kiln. Its standard input is the input of the serial port.
    #[default]
    Terminal,
    /// A file.
    File,
    /// A FIFO, which is created if it does not exist. The guest never waits for a reader: the
    /// oldest unread output is dropped.
    Fifo,
    /// No destination.
    None,
}
