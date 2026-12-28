//! Requests to add a disk, a network card, a shared directory, a vhost-user device, a pmem device
//! or a PCI device of the host to a running VM, and to merge the layers of its disks.
//!
//! The confined process of the VM cannot open files, so the client sends the open files of the
//! device with the request. The documents are generic over the type of a file, like those of a
//! fork.

use std::fs::File;
use std::net::Ipv4Addr;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

use kiln_error_codes::ErrorCode;
use kiln_spec::{DiskSpec, HostDeviceSpec, NetworkSpec, PmemSpec, ShareSpec, VhostUserSpec};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::forks::map_list;
use crate::{PassedFile, PassedFiles, Problem};

/// A request to add a disk to a running VM.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "AddDisk")]
pub struct AddDisk<F = PassedFile> {
    /// The disk. All paths must be absolute, and `layers` must be empty. The `id` is the one in the
    /// path of the request.
    pub disk: DiskSpec,
    /// The image or block device, open for reading. If the guest writes to the disk itself, the
    /// file is also open for writing.
    ///
    /// If the disk has a `server`, this is a connection to the server instead: a non-blocking Unix
    /// socket of type `SOCK_SEQPACKET`, over which the client has sent `hello`. The answer of the
    /// server must have arrived, and the client must not have read it.
    pub image: F,
    /// The directory of the socket, if the disk has a `server`. It can be open with `O_PATH`. Kiln
    /// uses it to connect again after a restart of the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_directory: Option<F>,
    /// The overlay, if the disk has an `overlay` or a `temporary_overlay`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<OverlayFiles<F>>,
}

/// The open files of an overlay. An empty file is a new overlay.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "OverlayFiles")]
pub struct OverlayFiles<F = PassedFile> {
    /// The overlay file, open for reading and writing.
    pub writable: F,
    /// The same file, opened separately and read-only.
    pub readable: F,
}

/// A request to replace the lowest layers of a disk with one merged layer.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "UseMergedLayer")]
pub struct UseMergedLayer<F = PassedFile> {
    /// The number of layers in the file, counted from the lowest one: first those in the `layers`
    /// of the disk, and then those that `mergeUnlistedLayers` has merged.
    #[schemars(range(min = 1))]
    pub count: usize,
    /// The absolute path of the merged layer, for the spec of the VM.
    pub path: PathBuf,
    /// The merged layer, open for reading only.
    pub layer: F,
}

/// A request to merge the layers of a disk that its spec does not contain.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MergeUnlistedLayers {
    /// An empty regular file for the merged layer, open for writing.
    pub file: PassedFile,
}

/// The numbers of the layers of a disk at the start of a merge.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct LayerCounts {
    /// The number of layers in the spec of the disk. They are below the merged layer.
    pub listed: usize,
    /// The number of layers in the file. The file stays empty if this is 0.
    pub unlisted: usize,
}

/// A request to add a network card to a running VM.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "AddNetwork")]
pub struct AddNetwork<F = PassedFile> {
    /// The network card. The `id` is the one in the path of the request.
    pub network: NetworkSpec,
    /// An open tap device with a 12-byte header before each frame. If the backend is `user`, this
    /// is a stream socket connected to passt, where the length of each frame precedes it as a
    /// 32-bit big-endian number.
    pub device: F,
    /// The files of the other queues of the tap device, if the card has several `queues`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_queues: Vec<F>,
    /// The MTU of the network in bytes.
    pub mtu: u16,
    /// A file that the VM keeps open for as long as it has the card, if the backend is `automatic`:
    /// the netlink socket that owns the host's packet filter rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<F>,
    /// The address at which the host reaches the guest, if the backend is `automatic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Ipv4Addr>,
    /// Open files of `/dev/vhost-net`, one for each of the `queues`, if the card has `vhost`. No
    /// other process may use them, and the client must close them after the request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vhost: Vec<F>,
}

/// A request to add a shared directory to a running VM.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "AddShare")]
pub struct AddShare<F = PassedFile> {
    /// The shared directory. The `path` must be absolute, and the `tag` is the one in the path of
    /// the request.
    pub share: ShareSpec,
    /// The directory, open with `O_RDONLY`. If the guest may write to it, the directory is also
    /// open with `O_APPEND`, and otherwise without. The flag has no other effect on a directory.
    /// The process that serves the directory derives the access of the guest from it.
    pub directory: F,
}

/// A request to add a vhost-user device to a running VM.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "AddVhostUser")]
pub struct AddVhostUser<F = PassedFile> {
    /// The vhost-user device. The `socket` must be absolute, and the `id` is the one in the path of
    /// the request.
    pub vhost_user: VhostUserSpec,
    /// A non-blocking connection to the `socket`, over which the client has sent nothing.
    pub connection: F,
    /// The directory of the `socket`, open with `O_PATH`. Kiln uses it to connect again after a
    /// restart of the back end.
    pub directory: F,
}

/// A request to add a pmem device to a running VM.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "AddPmem")]
pub struct AddPmem<F = PassedFile> {
    /// The pmem device. The `path` must be absolute, and the `id` is the one in the path of the
    /// request.
    pub pmem: PmemSpec,
    /// The image, open for reading and writing, or only for reading if the device is read-only.
    pub image: F,
}

/// A request to add a PCI device of the host to a running VM.
///
/// VFIO has two interfaces. With the newer one, `device` is the file of the device in
/// `/dev/vfio/devices`, and `memory` is `/dev/iommu`. With the older one, `device` is the file of
/// the IOMMU group in `/dev/vfio`, `memory` is `/dev/vfio/vfio`, and `group` is the number of the
/// group.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields, bound(deserialize = "F: Deserialize<'de>"))]
#[schemars(rename = "AddHostDevice")]
pub struct AddHostDevice<F = PassedFile> {
    /// The device. The `id` is the one in the path of the request.
    pub host_device: HostDeviceSpec,
    /// The file of the device or of its IOMMU group, open for reading and writing.
    pub device: F,
    /// The file for the memory that the device can access, open for reading and writing.
    pub memory: F,
    /// The number of the IOMMU group, with the older interface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
}

impl<F> AddDisk<F> {
    /// Converts every file with `convert`, which also receives the position of the file in the
    /// document as a JSON Pointer.
    ///
    /// # Errors
    ///
    /// Returns the first error of `convert`.
    pub fn try_map_files<G, E>(
        self,
        mut convert: impl FnMut(F, &str) -> Result<G, E>,
    ) -> Result<AddDisk<G>, E> {
        let image = convert(self.image, "/image/fd")?;
        let directory = self.server_directory;
        let directory = directory.map(|file| convert(file, "/server_directory/fd"));
        let overlay = self.overlay.map(|overlay| {
            Ok(OverlayFiles {
                writable: convert(overlay.writable, "/overlay/writable/fd")?,
                readable: convert(overlay.readable, "/overlay/readable/fd")?,
            })
        });
        Ok(AddDisk {
            disk: self.disk,
            image,
            server_directory: directory.transpose()?,
            overlay: overlay.transpose()?,
        })
    }
}

impl AddDisk {
    /// Checks the spec, sets the ID of the disk, and replaces the positions by the files that
    /// arrived with the request.
    pub(crate) fn files(
        mut self,
        id: &str,
        passed: Vec<OwnedFd>,
    ) -> Result<AddDisk<OwnedFd>, Box<Problem>> {
        set_id(&mut self.disk.id, id, "/disk/id")?;
        let checked = self.disk.require_absolute_paths();
        checked.map_err(|error| Box::new(Problem::of_spec(&error, "/disk")))?;
        if self.disk.has_overlay() != self.overlay.is_some() {
            let detail = "`overlay` is required if and only if the disk has an overlay";
            return Err(problem_at("/overlay", detail));
        }
        if self.disk.server.is_some() != self.server_directory.is_some() {
            let detail = "`server_directory` is required if and only if the disk has a `server`";
            return Err(problem_at("/server_directory", detail));
        }
        let mut passed = PassedFiles::new(passed);
        self.try_map_files(|file, pointer| passed.take(file, pointer))
    }
}

impl UseMergedLayer {
    /// Replaces the position by the file that arrived with the request.
    pub(crate) fn files(
        self,
        passed: Vec<OwnedFd>,
    ) -> Result<UseMergedLayer<OwnedFd>, Box<Problem>> {
        Ok(UseMergedLayer {
            count: self.count,
            path: self.path,
            layer: PassedFiles::new(passed).take(self.layer, "/layer/fd")?,
        })
    }
}

impl MergeUnlistedLayers {
    /// Takes the file from those that arrived with the request.
    pub(crate) fn file(&self, passed: Vec<OwnedFd>) -> Result<File, Box<Problem>> {
        let file = PassedFiles::new(passed).take(self.file, "/file/fd")?;
        Ok(file.into())
    }
}

impl<F> AddNetwork<F> {
    /// Converts every file with `convert`, which also receives the position of the file in the
    /// document as a JSON Pointer.
    ///
    /// # Errors
    ///
    /// Returns the first error of `convert`.
    pub fn try_map_files<G, E>(
        self,
        mut convert: impl FnMut(F, &str) -> Result<G, E>,
    ) -> Result<AddNetwork<G>, E> {
        let device = convert(self.device, "/device/fd")?;
        let other_queues = map_list(self.other_queues, "/other_queues", &mut convert)?;
        let rules = self.rules.map(|rules| convert(rules, "/rules/fd"));
        Ok(AddNetwork {
            network: self.network,
            device,
            other_queues,
            mtu: self.mtu,
            rules: rules.transpose()?,
            address: self.address,
            vhost: map_list(self.vhost, "/vhost", &mut convert)?,
        })
    }
}

impl AddNetwork {
    /// Sets the ID of the card, and replaces the positions by the files that arrived with the
    /// request.
    pub(crate) fn files(
        mut self,
        id: &str,
        passed: Vec<OwnedFd>,
    ) -> Result<AddNetwork<OwnedFd>, Box<Problem>> {
        set_id(&mut self.network.id, id, "/network/id")?;
        let mut passed = PassedFiles::new(passed);
        self.try_map_files(|file, pointer| passed.take(file, pointer))
    }
}

impl<F> AddShare<F> {
    /// Converts the file with `convert`, which also receives the position of the file in the
    /// document as a JSON Pointer.
    ///
    /// # Errors
    ///
    /// Returns the error of `convert`.
    pub fn try_map_files<G, E>(
        self,
        convert: impl FnOnce(F, &str) -> Result<G, E>,
    ) -> Result<AddShare<G>, E> {
        Ok(AddShare {
            share: self.share,
            directory: convert(self.directory, "/directory/fd")?,
        })
    }
}

impl AddShare {
    /// Sets the tag of the share, and replaces the position by the directory that arrived with the
    /// request.
    pub(crate) fn files(
        mut self,
        tag: &str,
        passed: Vec<OwnedFd>,
    ) -> Result<AddShare<OwnedFd>, Box<Problem>> {
        set_id(&mut self.share.tag, tag, "/share/tag")?;
        let mut passed = PassedFiles::new(passed);
        self.try_map_files(|file, pointer| passed.take(file, pointer))
    }
}

impl<F> AddVhostUser<F> {
    /// Converts every file with `convert`, which also receives the position of the file in the
    /// document as a JSON Pointer.
    ///
    /// # Errors
    ///
    /// Returns the first error of `convert`.
    pub fn try_map_files<G, E>(
        self,
        mut convert: impl FnMut(F, &str) -> Result<G, E>,
    ) -> Result<AddVhostUser<G>, E> {
        Ok(AddVhostUser {
            vhost_user: self.vhost_user,
            connection: convert(self.connection, "/connection/fd")?,
            directory: convert(self.directory, "/directory/fd")?,
        })
    }
}

impl AddVhostUser {
    /// Sets the ID of the device, and replaces the positions by the files that arrived with the
    /// request.
    pub(crate) fn files(
        mut self,
        id: &str,
        passed: Vec<OwnedFd>,
    ) -> Result<AddVhostUser<OwnedFd>, Box<Problem>> {
        set_id(&mut self.vhost_user.id, id, "/vhost_user/id")?;
        let mut passed = PassedFiles::new(passed);
        self.try_map_files(|file, pointer| passed.take(file, pointer))
    }
}

impl<F> AddPmem<F> {
    /// Converts the file with `convert`, which also receives the position of the file in the
    /// document as a JSON Pointer.
    ///
    /// # Errors
    ///
    /// Returns the error of `convert`.
    pub fn try_map_files<G, E>(
        self,
        convert: impl FnOnce(F, &str) -> Result<G, E>,
    ) -> Result<AddPmem<G>, E> {
        Ok(AddPmem {
            pmem: self.pmem,
            image: convert(self.image, "/image/fd")?,
        })
    }
}

impl AddPmem {
    /// Sets the ID of the device, and replaces the position by the image that arrived with the
    /// request.
    pub(crate) fn files(
        mut self,
        id: &str,
        passed: Vec<OwnedFd>,
    ) -> Result<AddPmem<OwnedFd>, Box<Problem>> {
        set_id(&mut self.pmem.id, id, "/pmem/id")?;
        let mut passed = PassedFiles::new(passed);
        self.try_map_files(|file, pointer| passed.take(file, pointer))
    }
}

impl<F> AddHostDevice<F> {
    /// Converts every file with `convert`, which also receives the position of the file in the
    /// document as a JSON Pointer.
    ///
    /// # Errors
    ///
    /// Returns the first error of `convert`.
    pub fn try_map_files<G, E>(
        self,
        mut convert: impl FnMut(F, &str) -> Result<G, E>,
    ) -> Result<AddHostDevice<G>, E> {
        Ok(AddHostDevice {
            host_device: self.host_device,
            device: convert(self.device, "/device/fd")?,
            memory: convert(self.memory, "/memory/fd")?,
            group: self.group,
        })
    }
}

impl AddHostDevice {
    /// Sets the ID of the device, and replaces the positions by the files that arrived with the
    /// request.
    pub(crate) fn files(
        mut self,
        id: &str,
        passed: Vec<OwnedFd>,
    ) -> Result<AddHostDevice<OwnedFd>, Box<Problem>> {
        set_id(&mut self.host_device.id, id, "/host_device/id")?;
        let mut passed = PassedFiles::new(passed);
        self.try_map_files(|file, pointer| passed.take(file, pointer))
    }
}

/// Sets the ID of a device to the one in the path of the request. `pointer` is the position of the
/// field.
fn set_id(field: &mut Option<String>, id: &str, pointer: &str) -> Result<(), Box<Problem>> {
    match field {
        Some(other) if other != id => {
            let detail = format!("the path of the request has the ID `{id}`, not `{other}`");
            Err(problem_at(pointer, &detail))
        }
        _ => {
            *field = Some(id.to_owned());
            Ok(())
        }
    }
}

/// Returns the problem of a value at `pointer` in the request.
fn problem_at(pointer: &str, detail: &str) -> Box<Problem> {
    Box::new(Problem {
        pointer: Some(pointer.to_owned()),
        ..Problem::new(ErrorCode::InvalidValue, detail)
    })
}
