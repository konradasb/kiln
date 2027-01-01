//! The files of devices that are added to a running VM.
//!
//! The process of a VM can open no files, so the client opens them. [`Client::add_disk`],
//! [`Client::add_network`], [`Client::add_share`], [`Client::add_vhost_user`], [`Client::add_pmem`]
//! and [`Client::add_host_device`] do this by themselves. These functions are for programs that
//! build the requests for [`Client::add_disk_with_files`], [`Client::add_network_with_files`],
//! [`Client::add_share_with_files`], [`Client::add_vhost_user_with_files`],
//! [`Client::add_pmem_with_files`] and [`Client::add_host_device_with_files`].
//!
//! [`Client::add_disk`]: crate::Client::add_disk
//! [`Client::add_network`]: crate::Client::add_network
//! [`Client::add_share`]: crate::Client::add_share
//! [`Client::add_vhost_user`]: crate::Client::add_vhost_user
//! [`Client::add_pmem`]: crate::Client::add_pmem
//! [`Client::add_host_device`]: crate::Client::add_host_device
//! [`Client::add_disk_with_files`]: crate::Client::add_disk_with_files
//! [`Client::add_network_with_files`]: crate::Client::add_network_with_files
//! [`Client::add_share_with_files`]: crate::Client::add_share_with_files
//! [`Client::add_vhost_user_with_files`]: crate::Client::add_vhost_user_with_files
//! [`Client::add_pmem_with_files`]: crate::Client::add_pmem_with_files
//! [`Client::add_host_device_with_files`]: crate::Client::add_host_device_with_files

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf, absolute};
use std::sync::Arc;

use kiln_api::{
    AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, NewNetwork, OverlayFiles,
};
use kiln_direct_io::PageCache;
use kiln_spec::{
    DiskSpec, HostDeviceSpec, NetworkBackend, NetworkSpec, PmemSpec, ShareSpec, VhostUserSpec,
};
use kiln_vfio_files::{HostDeviceFiles, VfioFilesError};
use rustix::fs::OFlags;

use crate::back_end::connect_to_back_end;
use crate::disk_file::{open, page_cache_of};
pub use crate::disk_server::{DiskServerFiles, connect_to_disk_server};
use crate::fork_files::{
    create_overlay_for, create_twice_opened, open_readable, open_tap, open_vhost,
};
pub use crate::overlay_use::remove_empty_overlay;
use crate::{Error, OverlayLocation};

/// The open files of a new disk.
#[derive(Debug)]
pub struct OpenDisk {
    /// The request with the files.
    pub request: AddDisk<OwnedFd>,
    /// The path of the overlay, if it did not exist before. If no VM uses it after all, the caller
    /// has to remove the file with [`remove_empty_overlay`].
    pub new_overlay: Option<PathBuf>,
}

/// Opens the image and the overlay of a disk. An overlay that does not exist is created. All paths
/// in the request are absolute.
///
/// If the disk has a disk server, this function connects to it, and waits for its answer until the
/// timeout in the spec.
///
/// A block device that the guest writes to is claimed exclusively, so the host cannot mount it
/// while the VM has the disk.
///
/// # Errors
///
/// Fails if a file cannot be opened, if the host uses the block device, if the disk server does not
/// answer, or if the image consists of several files.
pub fn open_disk(mut disk: DiskSpec) -> Result<OpenDisk, Error> {
    if !disk.referenced_files.is_empty() {
        let detail = "a disk with `referenced_files` cannot be added to a running VM; convert its \
                      image with `kiln disk convert`";
        return Err(Error::Disk {
            path: disk.path,
            source: io::Error::new(ErrorKind::Unsupported, detail),
        });
    }
    let has_overlay = disk.has_overlay();
    let page_cache = page_cache_of(&disk);
    let paths = [&mut disk.path].into_iter();
    let paths = paths
        .chain(&mut disk.overlay)
        .chain(&mut disk.temporary_overlay);
    for path in paths {
        *path = absolute(&*path).map_err(|source| Error::Disk {
            path: path.clone(),
            source,
        })?;
    }
    let (image, server_directory) = if let Some(server) = &disk.server {
        let files = connect_to_disk_server(&disk.path, server)?;
        (files.connection, Some(files.directory))
    } else {
        let is_writable = !disk.read_only && !has_overlay;
        let image = open_image(&disk.path, is_writable, page_cache);
        let image = image.map_err(|source| Error::Disk {
            path: disk.path.clone(),
            source,
        })?;
        (image.into(), None)
    };
    let (overlay, new_overlay) = match (&disk.overlay, &disk.temporary_overlay) {
        (Some(path), _) => {
            let (files, is_new) = open_overlay(path, page_cache)?;
            (Some(files), is_new.then(|| path.clone()))
        }
        (None, Some(directory)) => {
            let files = create_overlay_for(&disk, &OverlayLocation::Temporary(directory.clone()))?;
            let files = OverlayFiles {
                writable: files.writable,
                readable: files.readable,
            };
            (Some(files), None)
        }
        (None, None) => (None, None),
    };
    Ok(OpenDisk {
        request: AddDisk {
            disk,
            image,
            server_directory,
            overlay,
        },
        new_overlay,
    })
}

/// Opens an image or a block device.
fn open_image(path: &Path, is_writable: bool, page_cache: PageCache) -> io::Result<File> {
    // This checks the file type before the open, because the open of a FIFO can block forever.
    let kind = fs::metadata(path)?.file_type();
    if !kind.is_file() && !kind.is_block_device() {
        let detail = "the path is neither a regular file nor a block device";
        return Err(io::Error::new(ErrorKind::InvalidInput, detail));
    }
    let mut options = OpenOptions::new();
    options.read(true).write(is_writable);
    let claim = if is_writable && kind.is_block_device() {
        OFlags::EXCL
    } else {
        OFlags::empty()
    };
    options.custom_flags(claim.bits().cast_signed() | page_cache.custom_flags());
    open(&options, path, page_cache)
}

/// Opens an overlay, and creates it if it does not exist. Also returns whether it is new.
fn open_overlay(
    path: &Path,
    page_cache: PageCache,
) -> Result<(OverlayFiles<OwnedFd>, bool), Error> {
    let failed = |source| Error::Overlay {
        path: path.to_owned(),
        source,
    };
    let open_existing = || {
        let mut options = OpenOptions::new();
        let options = page_cache.apply_to(options.read(true).write(true));
        let writable = open(options, path, page_cache)?;
        Ok((writable, open_readable(path, page_cache)?))
    };
    let (files, is_new) = match create_twice_opened(path, page_cache) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => (open_existing(), false),
        created => (created, true),
    };
    let (writable, readable) = files.map_err(failed)?;
    let files = OverlayFiles {
        writable: writable.into(),
        readable: readable.into(),
    };
    Ok((files, is_new))
}

/// Opens the tap device of a network card, and the files of vhost-net if the card has `vhost`.
///
/// # Errors
///
/// Fails if the backend of the card is not `tap`, if the device cannot be opened, or if the card
/// has `vhost` and the host does not offer vhost-net.
pub fn open_network(network: NetworkSpec) -> Result<AddNetwork<OwnedFd>, Error> {
    let tap = network.tap.as_deref();
    let Some(tap) = tap.filter(|_| network.backend == NetworkBackend::Tap) else {
        let detail = "the network card has no tap device; create a network with `create_networks`, \
                      and pass its files";
        return Err(Error::InvalidRequest(detail.to_owned()));
    };
    let mut files = open_tap(tap, network.queues)?;
    if network.vhost {
        files.vhost = open_vhost(network.queues)?;
    }
    Ok(with_files(network, files))
}

/// Returns the request to add a network card on a network that is already open, such as one for a
/// child of a fork. The name of the tap device and the ports are those in the spec of the card.
#[must_use]
pub fn with_files(network: NetworkSpec, files: NewNetwork<OwnedFd>) -> AddNetwork<OwnedFd> {
    let NewNetwork {
        device,
        other_queues,
        mtu,
        rules,
        address,
        vhost,
        tap: _,
        ports: _,
    } = files;
    AddNetwork {
        network,
        device,
        other_queues,
        mtu,
        rules,
        address,
        vhost,
    }
}

/// Opens a shared directory with the flags that give the guest the access in the spec: `O_APPEND`
/// lets the guest write. The path in the request is absolute.
///
/// # Errors
///
/// Fails if the path is not a directory that this user can read.
pub fn open_share(mut share: ShareSpec) -> Result<AddShare<OwnedFd>, Error> {
    let mut flags = OFlags::DIRECTORY;
    if !share.read_only {
        flags |= OFlags::APPEND;
    }
    let open = || {
        let path = absolute(&share.path)?;
        let mut options = OpenOptions::new();
        let options = options.read(true).custom_flags(flags.bits().cast_signed());
        Ok((options.open(&path)?, path))
    };
    let (directory, path) = open().map_err(|source| Error::Share {
        path: share.path.clone(),
        source,
    })?;
    share.path = path;
    Ok(AddShare {
        share,
        directory: directory.into(),
    })
}

/// Connects to the back end of a vhost-user device, and opens the directory of its socket. The path
/// in the request is absolute.
///
/// # Errors
///
/// Fails if no back end accepts connections at the socket, or on another system than Linux.
pub fn open_vhost_user(mut vhost_user: VhostUserSpec) -> Result<AddVhostUser<OwnedFd>, Error> {
    let open = || {
        let socket = absolute(&vhost_user.socket)?;
        Ok((connect_to_back_end(&socket)?, socket))
    };
    let ((connection, directory), socket) = open().map_err(|source| Error::BackEnd {
        path: vhost_user.socket.clone(),
        source,
    })?;
    vhost_user.socket = socket;
    Ok(AddVhostUser {
        vhost_user,
        connection,
        directory,
    })
}

/// Opens the image of a pmem device. The path in the request is absolute.
///
/// A block device that the guest writes to is claimed exclusively, as in [`open_disk`].
///
/// # Errors
///
/// Fails if the image cannot be opened, or if the host uses the block device.
pub fn open_pmem(mut pmem: PmemSpec) -> Result<AddPmem<OwnedFd>, Error> {
    let open = || {
        let path = absolute(&pmem.path)?;
        Ok((open_image(&path, !pmem.read_only, PageCache::Used)?, path))
    };
    let (image, path) = open().map_err(|source| Error::Pmem {
        path: pmem.path.clone(),
        source,
    })?;
    pmem.path = path;
    Ok(AddPmem {
        pmem,
        image: image.into(),
    })
}

/// Opens the VFIO files of a PCI device of the host.
///
/// # Errors
///
/// Fails if the host has no such device, if the device is not bound to `vfio-pci`, or if it is in
/// use.
pub fn open_host_device(host_device: HostDeviceSpec) -> Result<AddHostDevice<OwnedFd>, Error> {
    let address = host_device.address;
    let files = HostDeviceFiles::open(&[address])?;
    let files = files.into_iter().next();
    let files = files.ok_or(VfioFilesError::NotFound { address })?;
    // The request owns its files, which devices of one VM can share otherwise.
    let owned = |file: Arc<File>| {
        let file = Arc::try_unwrap(file).or_else(|shared| shared.try_clone());
        file.map(OwnedFd::from)
            .map_err(|source| VfioFilesError::Open {
                address,
                path: "a copy of its VFIO file".to_owned(),
                source,
            })
    };
    Ok(AddHostDevice {
        host_device,
        device: owned(files.device)?,
        memory: owned(files.memory)?,
        group: files.group,
    })
}
