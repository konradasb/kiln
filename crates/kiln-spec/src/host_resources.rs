//! The resources of the host that a VM needs.
//!
//! The JSON Schema marks the same fields with the key `x-kiln-host-resource`, whose value lists the
//! possible uses. The use of a field can depend on others: a disk with an overlay only reads its
//! image.

use std::collections::BTreeMap;
use std::ffi::OsString;

use kiln_units::ByteSize;
use serde::Serialize;

use crate::error::{Step, pointer_to};
use crate::paths::{self, Located, PathField};
use crate::{NetworkBackend, NetworkSpec, SerialOutput, VmSpec};

/// The device with which the host kernel serves the queues of a network card.
const VHOST_NET: &str = "/dev/vhost-net";

/// The resources of the host that a VM needs, from [`VmSpec::host_resources`].
///
/// This does not include what every VM needs, such as `/dev/kvm` and the memory of the process
/// itself, or the CPU features of the guest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostResources {
    /// The maximum number of vCPUs while the VM runs. Each one needs a thread.
    pub vcpus: u32,
    /// The maximum size of the guest memory while the VM runs.
    pub memory: ByteSize,
    /// The size of the reserved huge pages that contain the memory, if it uses any.
    pub reserved_page_size: Option<ByteSize>,
    /// The resources with a name, by the part of the spec that needs them.
    pub named: BTreeMap<SpecPart, Vec<HostResource>>,
}

/// A part of a spec.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SpecPart {
    /// The name of the section, such as `boot` or `disks`.
    pub section: String,
    /// The ID or the tag of the device, if the section is a list. A device without an ID has its
    /// position here.
    pub device: Option<String>,
}

/// A resource of the host with a name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostResource {
    /// The JSON Pointer to the field within the part, such as `/layers/0`.
    pub field: String,
    /// The use of the resource.
    pub usage: HostUse,
    /// The name: a path, an address, or the name of a device. As in the spec, a path can refer to a
    /// [file descriptor](crate::PassedPath).
    pub name: OsString,
}

/// How a VM uses a resource of the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct HostUse {
    /// The kind of the resource.
    pub kind: HostResourceKind,
    /// The access to the resource.
    pub access: HostAccess,
}

/// The kind of a host resource.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum HostResourceKind {
    /// A file, a block device or a character device.
    File,
    /// A directory.
    Directory,
    /// A FIFO.
    Fifo,
    /// A Unix socket.
    Socket,
    /// An image that a disk server provides.
    ServedImage,
    /// A tap device.
    Tap,
    /// A network that Kiln manages: `automatic` or `user`.
    Network,
    /// A published port, in the notation of the spec.
    Port,
    /// A PCI device.
    PciDevice,
    /// The standard input and output of Kiln.
    Terminal,
}

/// The access to a host resource.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostAccess {
    /// Reads an existing resource.
    Read,
    /// Reads and writes an existing resource. A write to a directory creates files in it, and a
    /// socket accepts a connection.
    Write,
    /// Creates the resource. An existing file, directory or FIFO is used again.
    Create,
}

/// The uses that occur in a spec, for the marks in the schema.
impl HostUse {
    /// A file that is only read.
    pub(crate) const READ_FILE: Self = Self::new(HostResourceKind::File, HostAccess::Read);
    /// A file that is also written.
    pub(crate) const WRITE_FILE: Self = Self::new(HostResourceKind::File, HostAccess::Write);
    /// A file that Kiln creates.
    pub(crate) const CREATE_FILE: Self = Self::new(HostResourceKind::File, HostAccess::Create);
    /// A directory that is only read.
    pub(crate) const READ_DIRECTORY: Self =
        Self::new(HostResourceKind::Directory, HostAccess::Read);
    /// A directory in which files are created.
    pub(crate) const WRITE_DIRECTORY: Self =
        Self::new(HostResourceKind::Directory, HostAccess::Write);
    /// A directory that Kiln creates.
    pub(crate) const CREATE_DIRECTORY: Self =
        Self::new(HostResourceKind::Directory, HostAccess::Create);
    /// A FIFO that Kiln creates.
    pub(crate) const CREATE_FIFO: Self = Self::new(HostResourceKind::Fifo, HostAccess::Create);
    /// A socket of another program, to which Kiln connects.
    pub(crate) const CONNECT: Self = Self::new(HostResourceKind::Socket, HostAccess::Write);
    /// A socket on which Kiln listens.
    pub(crate) const LISTEN: Self = Self::new(HostResourceKind::Socket, HostAccess::Create);
    /// An image of a disk server.
    pub(crate) const READ_IMAGE: Self = Self::new(HostResourceKind::ServedImage, HostAccess::Read);
    /// An existing tap device.
    pub(crate) const USE_TAP: Self = Self::new(HostResourceKind::Tap, HostAccess::Write);
    /// A network that Kiln creates.
    pub(crate) const CREATE_NETWORK: Self =
        Self::new(HostResourceKind::Network, HostAccess::Create);
    /// A port on which the VM accepts connections.
    pub(crate) const PUBLISH_PORT: Self = Self::new(HostResourceKind::Port, HostAccess::Create);
    /// A PCI device for the guest.
    pub(crate) const USE_PCI_DEVICE: Self =
        Self::new(HostResourceKind::PciDevice, HostAccess::Write);
    /// The terminal of Kiln.
    pub(crate) const USE_TERMINAL: Self = Self::new(HostResourceKind::Terminal, HostAccess::Write);

    /// Returns the use of a resource of this kind.
    const fn new(kind: HostResourceKind, access: HostAccess) -> Self {
        Self { kind, access }
    }

    /// Returns the paths with this use.
    pub(crate) fn of<'spec>(
        self,
        fields: impl IntoIterator<Item = PathField<'spec>>,
    ) -> impl Iterator<Item = HostPath<'spec>> {
        let fields = fields.into_iter();
        fields.map(move |field| HostPath { field, usage: self })
    }
}

/// A path in a spec, with its use.
pub(crate) struct HostPath<'spec> {
    /// The path with the location of its field.
    pub(crate) field: PathField<'spec>,
    /// The use of the file.
    pub(crate) usage: HostUse,
}

impl Located for HostPath<'_> {
    fn steps_mut(&mut self) -> &mut Vec<Step> {
        self.field.steps_mut()
    }
}

/// A resource that is not a path: its use and its name, with the location of the field.
type NamedField = (Vec<Step>, HostUse, OsString);

impl Located for NamedField {
    fn steps_mut(&mut self) -> &mut Vec<Step> {
        &mut self.0
    }
}

impl HostResources {
    /// Returns whether a host with the resources in `available` also has these.
    ///
    /// Each part of the spec must use exactly the same resources in the same way. `available` may
    /// contain more parts, such as a device that the guest has released since then. The position of
    /// a device in its list is irrelevant.
    #[must_use]
    pub fn are_covered_by(&self, available: &Self) -> bool {
        // The complete pattern causes a compile error for each new field.
        let Self {
            vcpus,
            memory,
            reserved_page_size,
            named,
        } = self;
        let is_same = |(part, resources)| available.named.get(part) == Some(resources);
        *vcpus == available.vcpus
            && *memory == available.memory
            && *reserved_page_size == available.reserved_page_size
            && named.iter().all(is_same)
    }
}

impl VmSpec {
    /// Returns the resources of the host that the VM needs.
    #[must_use]
    pub fn host_resources(&self) -> HostResources {
        let mut copy = self.clone();
        let paths = copy.host_paths_mut().map(|HostPath { field, usage }| {
            let (steps, path) = field;
            (steps, usage, path.as_os_str().to_owned())
        });
        let mut named: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (steps, usage, name) in paths.chain(self.resources_without_path()) {
            let (part, steps) = self.part_at(&steps);
            named.entry(part).or_default().push(HostResource {
                field: pointer_to(steps),
                usage,
                name,
            });
        }
        HostResources {
            vcpus: self.cpu.possible(),
            memory: self.memory.max.unwrap_or(self.memory.size),
            reserved_page_size: self.memory.huge_pages.reserved_size(),
            named,
        }
    }

    /// Returns the resources that a field other than a path names or requests.
    fn resources_without_path(&self) -> impl Iterator<Item = NamedField> {
        let disks = self.disks.iter().enumerate();
        let images = disks.filter_map(|(position, disk)| {
            let steps = vec![
                Step::Entry(position),
                Step::Field("server".into()),
                Step::Field("image".into()),
            ];
            let image = &disk.server.as_ref()?.image;
            Some((steps, HostUse::READ_IMAGE, image.into()))
        });
        let networks = self.networks.iter().enumerate();
        let networks = networks.flat_map(|(position, card)| {
            paths::within_entry(position, card.resources_without_path())
        });
        let devices = self.host_devices.iter().enumerate();
        let devices = devices.map(|(position, device)| {
            let steps = vec![Step::Entry(position), Step::Field("address".into())];
            let address = device.address.to_string();
            (steps, HostUse::USE_PCI_DEVICE, address.into())
        });
        let has_terminal = self.serial.output == SerialOutput::Terminal;
        let terminal = has_terminal.then(|| {
            let steps = vec![Step::Field("output".into())];
            (steps, HostUse::USE_TERMINAL, "terminal".into())
        });
        paths::within("disks", images)
            .chain(paths::within("networks", networks))
            .chain(paths::within("host_devices", devices))
            .chain(paths::within("serial", terminal.into_iter()))
    }

    /// Returns the part of the spec that contains a field, and the location within this part.
    fn part_at<'steps>(&self, steps: &'steps [Step]) -> (SpecPart, &'steps [Step]) {
        let part = |section: &str, device| SpecPart {
            section: section.to_owned(),
            device,
        };
        match steps {
            [Step::Field(section), Step::Entry(position), rest @ ..] => {
                let id = self.device_id(section, *position).cloned();
                let device = id.unwrap_or_else(|| position.to_string());
                (part(section, Some(device)), rest)
            }
            [Step::Field(section), rest @ ..] => (part(section, None), rest),
            // Each resource belongs to a section.
            _ => (part("", None), steps),
        }
    }

    /// Returns the ID or the tag of the device at this position of a section.
    fn device_id(&self, section: &str, position: usize) -> Option<&String> {
        match section {
            "disks" => self.disks.get(position)?.id.as_ref(),
            "networks" => self.networks.get(position)?.id.as_ref(),
            "shares" => self.shares.get(position)?.tag.as_ref(),
            "vhost_user" => self.vhost_user.get(position)?.id.as_ref(),
            "pmem" => self.pmem.get(position)?.id.as_ref(),
            "host_devices" => self.host_devices.get(position)?.id.as_ref(),
            _ => None,
        }
    }
}

impl NetworkSpec {
    /// Returns the resources of the card without the socket, which is a path.
    fn resources_without_path(&self) -> impl Iterator<Item = NamedField> {
        let network = match self.backend {
            NetworkBackend::Automatic => Some("automatic"),
            NetworkBackend::User if self.socket.is_none() => Some("user"),
            NetworkBackend::User | NetworkBackend::Tap => None,
        };
        let network = network.map(|name| ("backend", HostUse::CREATE_NETWORK, name.into()));
        let tap = self.tap.as_ref();
        let tap = tap.map(|name| ("tap", HostUse::USE_TAP, name.into()));
        let vhost = self.vhost.then(|| VHOST_NET.into());
        let vhost = vhost.map(|path| ("vhost", HostUse::WRITE_FILE, path));
        let fields = [network, tap, vhost].into_iter().flatten();
        let fields = fields.map(|(field, usage, name)| {
            let steps = vec![Step::Field(field.into())];
            (steps, usage, name)
        });
        let ports = self.ports.iter().enumerate().map(|(position, port)| {
            let steps = vec![Step::Field("ports".into()), Step::Entry(position)];
            (steps, HostUse::PUBLISH_PORT, port.to_string().into())
        });
        fields.chain(ports)
    }
}

#[cfg(test)]
mod tests;
