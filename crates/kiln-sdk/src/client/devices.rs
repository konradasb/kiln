//! Requests to add devices to a running VM.

use std::fs;
use std::os::fd::{AsFd, OwnedFd};

use kiln_api::{
    AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, PassedFile, Vm,
};
use kiln_spec::{
    DiskSpec, HostDeviceSpec, NetworkSpec, PmemSpec, ShareSpec, VhostUserSpec, VmSpec,
};
use serde::Serialize;

use super::Client;
use super::requests::{path_of, path_step, read, to_json};
use crate::Error;
use crate::device_files::{
    OpenDisk, open_disk, open_host_device, open_network, open_pmem, open_share, open_vhost_user,
};

impl Client {
    /// Adds a disk to a running VM, and returns the VM. The guest detects the disk without a
    /// rescan. The VM needs `lifecycle.hotplug` in its spec.
    ///
    /// This method opens the image, and creates the overlay if it does not exist. If the disk has a
    /// disk server, this method connects to it, and waits for its answer. Without an ID, the disk
    /// gets the first free one, such as `disk1`.
    ///
    /// ```no_run
    /// use kiln_sdk::Client;
    /// use kiln_sdk::spec::DiskSpec;
    ///
    /// let client = Client::new("/run/web.sock");
    /// let disk = DiskSpec {
    ///     id: Some("data".to_owned()),
    ///     ..DiskSpec::new("/var/lib/data.img")
    /// };
    /// client.add_disk("web", disk)?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host or does not support hotplug, or if the
    /// disk cannot be used. The VM is unchanged after an [`Error::Problem`].
    pub fn add_disk(&self, name: &str, mut disk: DiskSpec) -> Result<Vm, Error> {
        if self.socket().is_none() {
            return Err(Error::FilesNotSent);
        }
        if disk.id.is_none() {
            disk.id = Some(free_id(&self.vm(name)?.spec, "disk"));
        }
        let OpenDisk {
            request,
            new_overlay,
        } = open_disk(disk)?;
        let added = self.add_disk_with_files(name, request);
        // After any other error, the VM may use the overlay.
        let is_unused = matches!(
            added,
            Err(Error::Problem(_) | Error::NotConnected { .. } | Error::InvalidRequest(_))
        );
        if let Some(path) = new_overlay.filter(|_| is_unused)
            && let Err(error) = fs::remove_file(&path)
        {
            log::warn!("cannot remove {}: {error}", path.display());
        }
        added
    }

    /// Adds a disk whose files the caller has opened, for example with
    /// [`crate::device_files::open_disk`]. The disk must have an ID.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host or does not support hotplug, or if the
    /// disk cannot be used. The VM is unchanged after an [`Error::Problem`].
    pub fn add_disk_with_files(&self, name: &str, request: AddDisk<OwnedFd>) -> Result<Vm, Error> {
        let id = request.disk.id.clone();
        let mut files = Vec::new();
        let request =
            request.try_map_files(|file, _| Ok::<_, Error>(position(file, &mut files)))?;
        self.add(name, "disks", id, &request, &files)
    }

    /// Adds a network card on an existing tap device to a running VM, and returns the VM. The guest
    /// detects the card without a rescan, and has to configure its address itself. The VM needs
    /// `lifecycle.hotplug` in its spec.
    ///
    /// Without an ID, the card gets the first free one, such as `net1`.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host or does not support hotplug, or if the
    /// card has no tap device or cannot be used. The VM is unchanged after an [`Error::Problem`].
    pub fn add_network(&self, name: &str, mut network: NetworkSpec) -> Result<Vm, Error> {
        if self.socket().is_none() {
            return Err(Error::FilesNotSent);
        }
        if network.id.is_none() {
            network.id = Some(free_id(&self.vm(name)?.spec, "net"));
        }
        self.add_network_with_files(name, open_network(network)?)
    }

    /// Adds a network card on a network that the caller has opened. The card must have an ID.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host or does not support hotplug, or if the
    /// card cannot be used. The VM is unchanged after an [`Error::Problem`].
    pub fn add_network_with_files(
        &self,
        name: &str,
        request: AddNetwork<OwnedFd>,
    ) -> Result<Vm, Error> {
        let id = request.network.id.clone();
        let mut files = Vec::new();
        let request =
            request.try_map_files(|file, _| Ok::<_, Error>(position(file, &mut files)))?;
        self.add(name, "networks", id, &request, &files)
    }

    /// Adds a shared directory to a running VM, and returns the VM. The guest detects the device
    /// without a rescan, and has to mount the directory by its tag. The VM needs
    /// `lifecycle.hotplug` in its spec.
    ///
    /// Without a tag, the share gets the first free one, such as `share0`.
    ///
    /// ```no_run
    /// use kiln_sdk::Client;
    /// use kiln_sdk::spec::ShareSpec;
    ///
    /// let client = Client::new("/run/web.sock");
    /// let share = ShareSpec {
    ///     tag: Some("src".to_owned()),
    ///     path: "/home/me/src".into(),
    ///     read_only: true,
    ///     extended_attributes: false,
    /// };
    /// client.add_share("web", share)?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host or does not support hotplug, or if the
    /// directory cannot be shared. The VM is unchanged after an [`Error::Problem`].
    pub fn add_share(&self, name: &str, mut share: ShareSpec) -> Result<Vm, Error> {
        if self.socket().is_none() {
            return Err(Error::FilesNotSent);
        }
        if share.tag.is_none() {
            share.tag = Some(free_id(&self.vm(name)?.spec, "share"));
        }
        self.add_share_with_files(name, open_share(share)?)
    }

    /// Adds a shared directory that the caller has opened, for example with
    /// [`crate::device_files::open_share`]. The share must have a tag.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host or does not support hotplug, or if the
    /// directory cannot be shared. The VM is unchanged after an [`Error::Problem`].
    pub fn add_share_with_files(
        &self,
        name: &str,
        request: AddShare<OwnedFd>,
    ) -> Result<Vm, Error> {
        let tag = request.share.tag.clone();
        let tag = tag.ok_or_else(|| Error::InvalidRequest("the share has no `tag`".to_owned()))?;
        let mut files = Vec::new();
        let request =
            request.try_map_files(|file, _| Ok::<_, Error>(position(file, &mut files)))?;
        self.add(name, "shares", Some(tag), &request, &files)
    }

    /// Adds a device that another process implements to a running VM, and returns the VM. The guest
    /// detects the device without a rescan. The back end must already listen at the socket, and the
    /// VM needs `lifecycle.hotplug` and `memory.shared` in its spec.
    ///
    /// Without an ID, the device gets the first free one, such as `vhost0`.
    ///
    /// ```no_run
    /// use kiln_sdk::Client;
    /// use kiln_sdk::spec::{VhostUserSpec, VhostUserType};
    ///
    /// let client = Client::new("/run/web.sock");
    /// let disk = VhostUserSpec::new(VhostUserType::Block, "/run/spdk/disk.sock");
    /// client.add_vhost_user("web", disk)?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host, does not support hotplug or has private
    /// memory, or if the back end cannot be used. The VM is unchanged after an [`Error::Problem`].
    pub fn add_vhost_user(&self, name: &str, mut device: VhostUserSpec) -> Result<Vm, Error> {
        if self.socket().is_none() {
            return Err(Error::FilesNotSent);
        }
        if device.id.is_none() {
            device.id = Some(free_id(&self.vm(name)?.spec, "vhost"));
        }
        self.add_vhost_user_with_files(name, open_vhost_user(device)?)
    }

    /// Adds a vhost-user device to whose back end the caller has connected, for example with
    /// [`crate::device_files::open_vhost_user`]. The device must have an ID.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host, does not support hotplug or has private
    /// memory, or if the back end cannot be used. The VM is unchanged after an [`Error::Problem`].
    pub fn add_vhost_user_with_files(
        &self,
        name: &str,
        request: AddVhostUser<OwnedFd>,
    ) -> Result<Vm, Error> {
        let id = request.vhost_user.id.clone();
        let mut files = Vec::new();
        let request =
            request.try_map_files(|file, _| Ok::<_, Error>(position(file, &mut files)))?;
        self.add(name, "vhost-user", id, &request, &files)
    }

    /// Adds a pmem device to a running VM, and returns the VM. The guest detects the device without
    /// a rescan, and has to mount its file system itself. The VM needs `lifecycle.hotplug` in its
    /// spec.
    ///
    /// Without an ID, the device gets the first free one, such as `pmem0`.
    ///
    /// ```no_run
    /// use kiln_sdk::Client;
    /// use kiln_sdk::spec::PmemSpec;
    ///
    /// let client = Client::new("/run/web.sock");
    /// let tools = PmemSpec {
    ///     id: Some("tools".to_owned()),
    ///     path: "/images/tools.ext4".into(),
    ///     read_only: true,
    ///     rate_limit: None,
    /// };
    /// client.add_pmem("web", tools)?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host or does not support hotplug, or if the
    /// image cannot be used. The VM is unchanged after an [`Error::Problem`].
    pub fn add_pmem(&self, name: &str, mut device: PmemSpec) -> Result<Vm, Error> {
        if self.socket().is_none() {
            return Err(Error::FilesNotSent);
        }
        if device.id.is_none() {
            device.id = Some(free_id(&self.vm(name)?.spec, "pmem"));
        }
        self.add_pmem_with_files(name, open_pmem(device)?)
    }

    /// Adds a pmem device whose image the caller has opened, for example with
    /// [`crate::device_files::open_pmem`]. The device must have an ID.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host or does not support hotplug, or if the
    /// image cannot be used. The VM is unchanged after an [`Error::Problem`].
    pub fn add_pmem_with_files(&self, name: &str, request: AddPmem<OwnedFd>) -> Result<Vm, Error> {
        let id = request.pmem.id.clone();
        let mut files = Vec::new();
        let request =
            request.try_map_files(|file, _| Ok::<_, Error>(position(file, &mut files)))?;
        self.add(name, "pmem", id, &request, &files)
    }

    /// Adds a PCI device of the host to a running VM, and returns the VM. The guest detects the
    /// device without a rescan. The device must be bound to `vfio-pci`, and the VM needs
    /// `lifecycle.hotplug` in its spec.
    ///
    /// The first such device pins the whole memory of the guest, so the response takes longer for a
    /// larger VM. Without an ID, the device gets the first free one, such as `host0`.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host or does not support hotplug, or if the
    /// device cannot be passed through. The VM is unchanged after an [`Error::Problem`].
    pub fn add_host_device(&self, name: &str, mut device: HostDeviceSpec) -> Result<Vm, Error> {
        if self.socket().is_none() {
            return Err(Error::FilesNotSent);
        }
        if device.id.is_none() {
            device.id = Some(free_id(&self.vm(name)?.spec, "host"));
        }
        self.add_host_device_with_files(name, open_host_device(device)?)
    }

    /// Adds a PCI device of the host whose files the caller has opened, for example with
    /// [`crate::device_files::open_host_device`]. The device must have an ID.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host or does not support hotplug, or if the
    /// device cannot be passed through. The VM is unchanged after an [`Error::Problem`].
    pub fn add_host_device_with_files(
        &self,
        name: &str,
        request: AddHostDevice<OwnedFd>,
    ) -> Result<Vm, Error> {
        let id = request.host_device.id.clone();
        let mut files = Vec::new();
        let request =
            request.try_map_files(|file, _| Ok::<_, Error>(position(file, &mut files)))?;
        self.add(name, "host-devices", id, &request, &files)
    }

    /// Sends the request to add a device.
    fn add(
        &self,
        name: &str,
        kind: &str,
        id: Option<String>,
        request: &impl Serialize,
        files: &[OwnedFd],
    ) -> Result<Vm, Error> {
        let id = id.ok_or_else(|| Error::InvalidRequest("the device has no `id`".to_owned()))?;
        let path = device_path(name, kind, &id);
        let files: Vec<_> = files.iter().map(AsFd::as_fd).collect();
        let response = self.send_with_files("PUT", &path, &to_json(request)?, &files)?;
        read(&response.body)
    }
}

/// Appends a file to those of a request, and returns its position.
fn position(file: OwnedFd, files: &mut Vec<OwnedFd>) -> PassedFile {
    files.push(file);
    PassedFile {
        fd: files.len().saturating_sub(1),
    }
}

/// Returns the path of a device in the API.
pub(super) fn device_path(name: &str, kind: &str, id: &str) -> String {
    format!("{}/{kind}/{}", path_of(name), path_step(id))
}

/// Returns the IDs of all devices that can be removed, except for the tags of shared directories. A
/// tag can be the same as an ID.
pub(super) fn ids(spec: &VmSpec) -> impl Iterator<Item = &str> {
    let disks = spec.disks.iter().filter_map(|disk| disk.id.as_deref());
    let networks = spec.networks.iter().filter_map(|card| card.id.as_deref());
    let vhost_user = spec
        .vhost_user
        .iter()
        .filter_map(|device| device.id.as_deref());
    let pmem = spec.pmem.iter().filter_map(|device| device.id.as_deref());
    let hosts = spec
        .host_devices
        .iter()
        .filter_map(|device| device.id.as_deref());
    let virtio = disks.chain(networks).chain(vhost_user).chain(pmem);
    virtio.chain(hosts)
}

/// Returns the tags of all shared directories.
pub(super) fn tags(spec: &VmSpec) -> impl Iterator<Item = &str> {
    spec.shares.iter().filter_map(|share| share.tag.as_deref())
}

/// Returns the first ID with this prefix and a number that no device has.
fn free_id(spec: &VmSpec, prefix: &str) -> String {
    let mut candidates = (0_u32..).map(|number| format!("{prefix}{number}"));
    let is_used = |candidate: &str| ids(spec).chain(tags(spec)).any(|id| id == candidate);
    let free = candidates.find(|candidate| !is_used(candidate));
    free.unwrap_or_default()
}
