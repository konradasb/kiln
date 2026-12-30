//! Requests to add devices to a running VM and to remove them.

use std::fs::{self, File, OpenOptions};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{self, Path};
use std::thread;
use std::time::{Duration, Instant};

use kiln_api::{
    AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, LayerCounts,
    MergeUnlistedLayers, PassedFile, UseMergedLayer, Vm, VmState,
};
use kiln_spec::{
    DiskSpec, HostDeviceSpec, NetworkSpec, PmemSpec, ShareSpec, VhostUserSpec, VmSpec,
};
use serde::Serialize;

use super::{Client, path_of, path_step, read, to_json};
use crate::Error;
use crate::device_files::{
    OpenDisk, open_disk, open_host_device, open_network, open_pmem, open_share, open_vhost_user,
};
use crate::disk_file::page_cache_of;
use crate::fork_files::open_readable;

/// The interval between two checks whether the guest has released a device.
const INTERVAL: Duration = Duration::from_millis(5);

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
    /// disk cannot be used. The VM is unchanged then.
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
        let is_unused = matches!(added, Err(Error::Problem(_) | Error::NotConnected { .. }));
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
    /// disk cannot be used. The VM is unchanged then.
    pub fn add_disk_with_files(&self, name: &str, request: AddDisk<OwnedFd>) -> Result<Vm, Error> {
        let id = request.disk.id.clone();
        let mut files = Vec::new();
        let request =
            request.try_map_files(|file, _| Ok::<_, Error>(position(file, &mut files)))?;
        self.add(name, "disks", id, &request, &files)
    }

    /// Merges the layers of a disk that its spec does not contain into a new file, and returns the
    /// numbers of the layers. They are former temporary overlays, which have no path, or come from
    /// a snapshot below a temporary overlay. The VM needs `lifecycle.forkable` in its spec. The
    /// guest is paused briefly at the start, and runs during the merge.
    ///
    /// If the spec contains no layers, [`Self::use_merged_layer`] can replace the layers with this
    /// file. Otherwise, merge the file with the layers in the spec first. `kiln disk merge --vm`
    /// performs all steps.
    ///
    /// Only the current user can read the file. No file remains after an error, or if the disk has
    /// no such layers.
    ///
    /// # Errors
    ///
    /// Fails if the file exists or cannot be written, if the VM does not exist, is on another host
    /// or is not forkable, or if it stops or reboots during the merge.
    pub fn merge_unlisted_layers(
        &self,
        name: &str,
        id: &str,
        merged: &Path,
    ) -> Result<LayerCounts, Error> {
        if self.socket().is_none() {
            return Err(Error::FilesNotSent);
        }
        let mut options = OpenOptions::new();
        let file = options
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(merged);
        let file = file.map_err(|source| Error::Overlay {
            path: merged.to_owned(),
            source,
        })?;
        let counts = self.request_layer_merge(name, id, &file);
        if !matches!(&counts, Ok(counts) if counts.unlisted > 0)
            && let Err(error) = fs::remove_file(merged)
        {
            log::warn!("cannot remove {}: {error}", merged.display());
        }
        counts
    }

    /// Requests a merge, and passes the file for it.
    fn request_layer_merge(&self, name: &str, id: &str, file: &File) -> Result<LayerCounts, Error> {
        let request = MergeUnlistedLayers {
            file: PassedFile { fd: 0 },
        };
        let target = format!("{}/unlisted-layers", device_path(name, "disks", id));
        let response =
            self.send_with_files("POST", &target, &to_json(&request)?, &[file.as_fd()])?;
        read(&response.body)
    }

    /// Replaces the lowest `count` layers of a disk with the merged layer in the file `merged`, and
    /// returns the VM. The content of the disk stays the same. The VM needs `lifecycle.forkable` in
    /// its spec, and the guest is paused during the replacement.
    ///
    /// `kiln disk merge` creates such a file from the lowest layers in the spec, also while the VM
    /// is running. Its option `--vm` performs both steps. The file can also contain the layers of
    /// [`Self::merge_unlisted_layers`].
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be opened, if the VM does not exist, is on another host or is not
    /// forkable, or if the file does not contain exactly these layers. The VM is unchanged then.
    pub fn use_merged_layer(
        &self,
        name: &str,
        id: &str,
        count: usize,
        merged: &Path,
    ) -> Result<Vm, Error> {
        if self.socket().is_none() {
            return Err(Error::FilesNotSent);
        }
        let open = |source| Error::Overlay {
            path: merged.to_owned(),
            source,
        };
        let path = path::absolute(merged).map_err(open)?;
        let spec = self.vm(name)?.spec;
        let disk = spec
            .disks
            .iter()
            .find(|disk| disk.id.as_deref() == Some(id));
        // The VM refuses an unknown disk.
        let page_cache = disk.map_or_default(page_cache_of);
        let layer = open_readable(merged, page_cache).map_err(open)?;
        let request = UseMergedLayer {
            count,
            path,
            layer: PassedFile { fd: 0 },
        };
        let target = format!("{}/merged-layer", device_path(name, "disks", id));
        let response =
            self.send_with_files("PUT", &target, &to_json(&request)?, &[layer.as_fd()])?;
        read(&response.body)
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
    /// card has no tap device or cannot be used. The VM is unchanged then.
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
    /// card cannot be used. The VM is unchanged then.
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
    /// directory cannot be shared. The VM is unchanged then.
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
    /// directory cannot be shared. The VM is unchanged then.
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
    /// memory, or if the back end cannot be used. The VM is unchanged then.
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
    /// memory, or if the back end cannot be used. The VM is unchanged then.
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
    /// image cannot be used. The VM is unchanged then.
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
    /// image cannot be used. The VM is unchanged then.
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
    /// device cannot be passed through. The VM is unchanged then.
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
    /// device cannot be passed through. The VM is unchanged then.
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

    /// Requests the guest to release a disk, and returns the VM. The guest may take its time:
    /// [`wait_for_removal`](Self::wait_for_removal) waits for it. A repeated request notifies the
    /// guest again.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such disk.
    pub fn remove_disk(&self, name: &str, id: &str) -> Result<Vm, Error> {
        self.request("DELETE", &device_path(name, "disks", id), &[])
    }

    /// Requests the guest to release a network card, like [`remove_disk`](Self::remove_disk).
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such card.
    pub fn remove_network(&self, name: &str, id: &str) -> Result<Vm, Error> {
        self.request("DELETE", &device_path(name, "networks", id), &[])
    }

    /// Requests the guest to release a shared directory, like [`remove_disk`](Self::remove_disk).
    /// The guest should unmount the directory first. The files on the host remain.
    /// [`wait_for_share_removal`](Self::wait_for_share_removal) waits for the guest.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no share with this
    /// tag.
    pub fn remove_share(&self, name: &str, tag: &str) -> Result<Vm, Error> {
        self.request("DELETE", &device_path(name, "shares", tag), &[])
    }

    /// Requests the guest to release a vhost-user device, like [`remove_disk`](Self::remove_disk).
    /// Kiln closes the connection to the back end after the removal.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such device.
    pub fn remove_vhost_user(&self, name: &str, id: &str) -> Result<Vm, Error> {
        self.request("DELETE", &device_path(name, "vhost-user", id), &[])
    }

    /// Requests the guest to release a pmem device, like [`remove_disk`](Self::remove_disk). The
    /// guest should unmount its file system first. The image on the host remains.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such device.
    pub fn remove_pmem(&self, name: &str, id: &str) -> Result<Vm, Error> {
        self.request("DELETE", &device_path(name, "pmem", id), &[])
    }

    /// Requests the guest to release a PCI device of the host, like
    /// [`remove_disk`](Self::remove_disk). The host can use the device again after the removal.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such device.
    pub fn remove_host_device(&self, name: &str, id: &str) -> Result<Vm, Error> {
        self.request("DELETE", &device_path(name, "host-devices", id), &[])
    }

    /// Waits until a VM has no disk, network card, vhost-user device, pmem device or PCI device of
    /// the host with this ID, at most for `timeout`. A stopped VM releases all devices.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::TimedOut`] if the guest does not release the device in time. The request
    /// for the removal stays in effect.
    pub fn wait_for_removal(&self, name: &str, id: &str, timeout: Duration) -> Result<(), Error> {
        self.wait_until(name, timeout, |spec| !ids(spec).any(|known| known == id))
    }

    /// Waits until a VM has no shared directory with this tag, like
    /// [`wait_for_removal`](Self::wait_for_removal).
    ///
    /// # Errors
    ///
    /// Fails with [`Error::TimedOut`] if the guest does not release the directory in time. The
    /// request for the removal stays in effect.
    pub fn wait_for_share_removal(
        &self,
        name: &str,
        tag: &str,
        timeout: Duration,
    ) -> Result<(), Error> {
        self.wait_until(name, timeout, |spec| !tags(spec).any(|known| known == tag))
    }

    /// Waits until the spec of a VM fulfils a condition or the VM has stopped, at most for
    /// `timeout`.
    fn wait_until(
        &self,
        name: &str,
        timeout: Duration,
        is_done: impl Fn(&VmSpec) -> bool,
    ) -> Result<(), Error> {
        let started = Instant::now();
        loop {
            let vm = self.vm(name)?;
            if vm.state == VmState::Stopped || is_done(&vm.spec) {
                return Ok(());
            }
            if started.elapsed() >= timeout {
                return Err(Error::TimedOut);
            }
            thread::sleep(INTERVAL);
        }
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
fn device_path(name: &str, kind: &str, id: &str) -> String {
    format!("{}/{kind}/{}", path_of(name), path_step(id))
}

/// Returns the IDs of all devices that can be removed, except for the tags of shared directories. A
/// tag can be the same as an ID.
fn ids(spec: &VmSpec) -> impl Iterator<Item = &str> {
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
fn tags(spec: &VmSpec) -> impl Iterator<Item = &str> {
    spec.shares.iter().filter_map(|share| share.tag.as_deref())
}

/// Returns the first ID with this prefix and a number that no device has.
fn free_id(spec: &VmSpec, prefix: &str) -> String {
    let mut candidates = (0_u32..).map(|number| format!("{prefix}{number}"));
    let is_used = |candidate: &str| ids(spec).chain(tags(spec)).any(|id| id == candidate);
    let free = candidates.find(|candidate| !is_used(candidate));
    free.unwrap_or_default()
}
