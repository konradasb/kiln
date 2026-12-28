//! Requests to fork a VM.
//!
//! A confined VM process cannot open files, and neither can its children, which are copies of it.
//! The client therefore creates all resources of the children and sends the open files. The
//! documents are generic over the type of a file, `F`: an open file in the client and in the
//! server, and the position of the file in the JSON document.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};

use kiln_spec::{Metadata, PublishedPort, size_schema};
use kiln_units::ByteSize;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{HostProcess, PassedFile, PassedFiles, Problem, Vm};

/// A request to fork a VM. All children continue from the same instant of the parent, with its
/// memory and disk contents.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "CreateForks")]
pub struct CreateForks<F = PassedFile> {
    /// The children. Each is a VM in a process of its own.
    #[schemars(length(min = 1))]
    pub children: Vec<NewChild<F>>,
    /// New overlays for the parent, keyed by disk ID: one for each disk with an overlay. The writes
    /// so far become a read-only layer that all of the VMs share. If the guest has written nothing
    /// since the last fork, the parent keeps its overlay and does not use the new one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub disks: BTreeMap<String, NewOverlay<F>>,
    /// Whether the children run at once. Otherwise they are paused. The parent resumes in either
    /// case if it was running.
    #[serde(default)]
    pub start: bool,
}

/// The name and the resources of a child.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "NewChild")]
pub struct NewChild<F = PassedFile> {
    /// The name of the child.
    pub name: String,
    /// The listening Unix socket on which the child serves its API. A client can connect at once,
    /// and receives a response when the child is ready. The creator of the socket has to remove it.
    pub listener: F,
    /// The standard input of the child's process. The default is that of the parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdin: Option<F>,
    /// The standard output of the child's process, which receives the console output of the guest
    /// if the parent has a console. The default is that of the parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout: Option<F>,
    /// How much of the newest output to keep, if the standard output is a file. Older output is
    /// replaced by a hole. Without this, the file keeps all output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "size_schema")]
    pub keep: Option<ByteSize>,
    /// The standard error of the child's process, which receives Kiln's log. The default is that of
    /// the parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr: Option<F>,
    /// The networks of the child, keyed by the ID of the network card: one for each card of the
    /// parent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub networks: BTreeMap<String, NewNetwork<F>>,
    /// The vsock device of the child, if the parent has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vsock: Option<NewVsock<F>>,
    /// The overlays of the child, keyed by disk ID: one for each disk of the parent with an
    /// overlay.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub disks: BTreeMap<String, NewOverlay<F>>,
    /// The metadata document of the child. The default is that of the parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Metadata>,
}

/// The network of a child's network card. The guest keeps its addresses, so this must be a
/// different network from that of the parent.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "NewNetwork")]
pub struct NewNetwork<F = PassedFile> {
    /// An open tap device with a 12-byte header before each frame. If the backend of the parent's
    /// card is `user` and `tap` is absent, this is a stream socket connected to passt, where the
    /// length of each frame precedes it as a 32-bit big-endian number.
    pub device: F,
    /// The files of the other queues of the tap device, if the parent's card has several `queues`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_queues: Vec<F>,
    /// The MTU of the network in bytes, which must be that of the parent's network.
    pub mtu: u16,
    /// The name of the tap device, if the VM can open the device again when it restarts. Without
    /// this, the network is treated like one that Kiln created, and uses the same addresses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
    /// A file that the child keeps open for as long as it has the network, such as the netlink
    /// socket that owns the host's packet filter rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<F>,
    /// The address at which the host reaches the guest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Ipv4Addr>,
    /// The ports of the host that passt forwards to the guest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(with = "Vec<String>")]
    pub ports: Vec<PublishedPort>,
    /// Open files of `/dev/vhost-net`, one for each of the `queues`, if the card of the parent has
    /// `vhost`. No other process may use them, and the client must close them after the request.
    /// Without them, Kiln serves the card of the child itself, and its `vhost` is `false`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vhost: Vec<F>,
}

/// The vsock device of a child.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "NewVsock")]
pub struct NewVsock<F = PassedFile> {
    /// The listening Unix socket for connections to the guest.
    pub listener: F,
    /// The absolute path of this socket. The creator of the socket has to remove it.
    pub socket: PathBuf,
    /// The CID of the guest. The default is a random one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 3, max = 4_294_967_294_u32))]
    pub cid: Option<u32>,
}

/// A new overlay, which receives all further writes of the guest. Either `overlay` or
/// `temporary_overlay` is set, as in the spec of a disk.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "NewOverlay")]
#[schemars(extend("oneOf" = [
    { "required": ["overlay"] },
    { "required": ["temporary_overlay"] },
]))]
pub struct NewOverlay<F = PassedFile> {
    /// The absolute path of the overlay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<PathBuf>,
    /// The absolute path of the directory on whose file system the unnamed overlay is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary_overlay: Option<PathBuf>,
    /// The empty overlay file, open for reading and writing.
    pub writable: F,
    /// The same file, opened separately and read-only.
    pub readable: F,
}

/// The result of forking a VM.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct Forks {
    /// The current state of the parent. Its disks have new overlays if the guest had written
    /// anything.
    pub vm: Vm,
    /// The children, in the order of the request.
    pub children: Vec<ForkedChild>,
}

/// The result of creating one child.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct ForkedChild {
    /// The name of the child.
    pub name: String,
    /// The process of the child. The VM may not be ready yet. The API of the child responds as soon
    /// as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<HostProcess>,
    /// The reason why the host refused to create the process, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
}

impl<F> CreateForks<F> {
    /// Converts every file with `convert`, which also receives the position of the file in the
    /// document as a JSON Pointer.
    ///
    /// # Errors
    ///
    /// Returns the first error of `convert`.
    pub fn try_map_files<G, E>(
        self,
        mut convert: impl FnMut(F, &str) -> Result<G, E>,
    ) -> Result<CreateForks<G>, E> {
        let convert = &mut convert;
        let children = self.children.into_iter().enumerate();
        let children =
            children.map(|(index, child)| child.map_files(&format!("/children/{index}"), convert));
        Ok(CreateForks {
            children: children.collect::<Result<_, E>>()?,
            disks: map_overlays(self.disks, "", convert)?,
            start: self.start,
        })
    }
}

impl CreateForks {
    /// Returns every path and its position in the document as a JSON Pointer.
    pub(crate) fn paths(&self) -> Vec<(String, &Path)> {
        let mut paths = overlay_paths(&self.disks, "");
        for (index, child) in self.children.iter().enumerate() {
            let place = format!("/children/{index}");
            paths.extend(overlay_paths(&child.disks, &place));
            let vsock = child.vsock.iter();
            paths.extend(vsock.map(|vsock| (format!("{place}/vsock/socket"), &*vsock.socket)));
        }
        paths
    }

    /// Replaces the positions by the files that arrived with the request.
    pub(crate) fn files(self, passed: Vec<OwnedFd>) -> Result<CreateForks<OwnedFd>, Box<Problem>> {
        let mut passed = PassedFiles::new(passed);
        self.try_map_files(|file, pointer| passed.take(file, pointer))
    }
}

impl<F> NewChild<F> {
    /// Converts the files of the child, which is at `place` in the document.
    fn map_files<G, E>(
        self,
        place: &str,
        convert: &mut impl FnMut(F, &str) -> Result<G, E>,
    ) -> Result<NewChild<G>, E> {
        let listener = convert(self.listener, &format!("{place}/listener/fd"))?;
        let mut standard = |file: Option<F>, name| {
            let file = file.map(|file| convert(file, &format!("{place}/{name}/fd")));
            file.transpose()
        };
        let stdin = standard(self.stdin, "stdin")?;
        let stdout = standard(self.stdout, "stdout")?;
        let stderr = standard(self.stderr, "stderr")?;
        let networks = self.networks.into_iter().map(|(id, network)| {
            let place = format!("{place}/networks/{}", pointer_step(&id));
            Ok((id, network.map_files(&place, convert)?))
        });
        let networks = networks.collect::<Result<_, E>>()?;
        let vsock = self.vsock.map(|vsock| {
            Ok(NewVsock {
                listener: convert(vsock.listener, &format!("{place}/vsock/listener/fd"))?,
                socket: vsock.socket,
                cid: vsock.cid,
            })
        });
        Ok(NewChild {
            name: self.name,
            listener,
            stdin,
            stdout,
            keep: self.keep,
            stderr,
            networks,
            vsock: vsock.transpose()?,
            disks: map_overlays(self.disks, place, convert)?,
            metadata: self.metadata,
        })
    }
}

impl NewNetwork<OwnedFd> {
    /// Appends the open files to `files`: the device, its other queues, the rules and those of
    /// vhost-net, in this order. Returns the document that refers to them by index.
    #[must_use]
    pub fn with_indices(self, files: &mut Vec<OwnedFd>) -> NewNetwork {
        let mut append = |file| {
            files.push(file);
            PassedFile {
                fd: files.len().saturating_sub(1),
            }
        };
        NewNetwork {
            device: append(self.device),
            other_queues: self.other_queues.into_iter().map(&mut append).collect(),
            mtu: self.mtu,
            tap: self.tap,
            rules: self.rules.map(&mut append),
            address: self.address,
            ports: self.ports,
            vhost: self.vhost.into_iter().map(append).collect(),
        }
    }
}

impl NewNetwork {
    /// Replaces the indices in several documents by the files that arrived with them.
    ///
    /// # Errors
    ///
    /// Fails if a file is missing, or if two documents refer to the same one.
    pub fn all_with_files(
        networks: Vec<Self>,
        passed: Vec<OwnedFd>,
    ) -> Result<Vec<NewNetwork<OwnedFd>>, Box<Problem>> {
        let mut passed = PassedFiles::new(passed);
        let networks = networks.into_iter().enumerate().map(|(index, network)| {
            network.map_files(&format!("/{index}"), &mut |file, pointer| {
                passed.take(file, pointer)
            })
        });
        networks.collect()
    }
}

impl<F: AsRawFd> NewNetwork<F> {
    /// Returns the document that refers to the files by their numbers in this process.
    #[must_use]
    pub fn numbers(&self) -> NewNetwork {
        // The number of an open file is never negative.
        let number = |file: &F| PassedFile {
            fd: usize::try_from(file.as_raw_fd()).unwrap_or(usize::MAX),
        };
        NewNetwork {
            device: number(&self.device),
            other_queues: self.other_queues.iter().map(number).collect(),
            mtu: self.mtu,
            tap: self.tap.clone(),
            rules: self.rules.as_ref().map(number),
            address: self.address,
            ports: self.ports.clone(),
            vhost: self.vhost.iter().map(number).collect(),
        }
    }
}

impl NewNetwork {
    /// Replaces the numbers by the files that arrived under these numbers. `duplicate` returns the
    /// file for a number.
    ///
    /// # Errors
    ///
    /// Returns the first error of `duplicate`.
    pub fn with_files<E>(
        self,
        mut duplicate: impl FnMut(PassedFile) -> Result<OwnedFd, E>,
    ) -> Result<NewNetwork<OwnedFd>, E> {
        self.map_files("", &mut |file, _| duplicate(file))
    }
}

impl<F> NewNetwork<F> {
    /// Returns all files of the network.
    pub(crate) fn files(&self) -> impl Iterator<Item = &F> {
        let device = [&self.device].into_iter();
        let network = device.chain(&self.other_queues).chain(&self.rules);
        network.chain(&self.vhost)
    }

    /// Converts the files of the network, which is at `place` in the document.
    fn map_files<G, E>(
        self,
        place: &str,
        convert: &mut impl FnMut(F, &str) -> Result<G, E>,
    ) -> Result<NewNetwork<G>, E> {
        let device = convert(self.device, &format!("{place}/device/fd"))?;
        let other_queues = map_list(self.other_queues, &format!("{place}/other_queues"), convert)?;
        let rules = self.rules;
        let rules = rules.map(|rules| convert(rules, &format!("{place}/rules/fd")));
        Ok(NewNetwork {
            device,
            other_queues,
            mtu: self.mtu,
            tap: self.tap,
            rules: rules.transpose()?,
            address: self.address,
            ports: self.ports,
            vhost: map_list(self.vhost, &format!("{place}/vhost"), convert)?,
        })
    }
}

/// Converts the files of a list, which is at `place` in the document.
pub(crate) fn map_list<F, G, E>(
    files: Vec<F>,
    place: &str,
    convert: &mut impl FnMut(F, &str) -> Result<G, E>,
) -> Result<Vec<G>, E> {
    let files = files.into_iter().enumerate();
    files
        .map(|(position, file)| convert(file, &format!("{place}/{position}/fd")))
        .collect()
}

/// Returns the paths of overlays, whose map is within `place` in the document.
fn overlay_paths<'a>(
    overlays: &'a BTreeMap<String, NewOverlay>,
    place: &str,
) -> Vec<(String, &'a Path)> {
    let paths = overlays.iter().flat_map(|(id, overlay)| {
        let place = format!("{place}/disks/{}", pointer_step(id));
        let paths = [
            ("overlay", &overlay.overlay),
            ("temporary_overlay", &overlay.temporary_overlay),
        ];
        let paths = paths.into_iter();
        paths.filter_map(move |(field, path)| Some((format!("{place}/{field}"), path.as_deref()?)))
    });
    paths.collect()
}

/// Converts the files of overlays, whose map is within `place` in the document.
fn map_overlays<F, G, E>(
    overlays: BTreeMap<String, NewOverlay<F>>,
    place: &str,
    convert: &mut impl FnMut(F, &str) -> Result<G, E>,
) -> Result<BTreeMap<String, NewOverlay<G>>, E> {
    let overlays = overlays.into_iter().map(|(id, overlay)| {
        let place = format!("{place}/disks/{}", pointer_step(&id));
        let overlay = NewOverlay {
            overlay: overlay.overlay,
            temporary_overlay: overlay.temporary_overlay,
            writable: convert(overlay.writable, &format!("{place}/writable/fd"))?,
            readable: convert(overlay.readable, &format!("{place}/readable/fd"))?,
        };
        Ok((id, overlay))
    });
    overlays.collect()
}

/// Escapes an ID for use in a JSON Pointer.
pub(crate) fn pointer_step(id: &str) -> String {
    id.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests;
