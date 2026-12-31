//! The files that the children of a fork need.
//!
//! The process of a VM can open no files, so the client creates the sockets, the overlays and the
//! tap devices of the children and passes them on. [`Client::fork`](crate::Client::fork) does this
//! by itself. These functions are for programs that build the request for
//! [`Client::fork_with_files`](crate::Client::fork_with_files).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf, absolute};
use std::process;

use kiln_api::{NewNetwork, NewOverlay};
use kiln_direct_io::PageCache;
use kiln_spec::{DiskSpec, NetworkSpec, VmSpec};
use kiln_unix_socket::MAX_PASSED_FILES;

use crate::disk_file::{create, open, page_cache_of};
use crate::{Client, Error, OverlayLocation};

/// The device file of the driver vhost-net.
pub(crate) const VHOST_NET: &str = "/dev/vhost-net";

/// The permissions of an overlay. Only the user who runs the VM can read what a guest wrote.
const OVERLAY_MODE: u32 = 0o600;

/// Creates a listening Unix socket to which only this user can connect. The socket of a killed
/// process is replaced. The caller has to remove the socket.
///
/// # Errors
///
/// Fails if another process listens there, or the socket cannot be created.
pub fn listen(path: &Path) -> Result<OwnedFd, Error> {
    let (listener, path) = kiln_unix_socket::listen(path).map_err(Error::ChildSocket)?;
    path.keep();
    Ok(listener.into())
}

/// Opens a tap device in the network namespace of the calling thread, and reads its MTU. `queues`
/// is the number of queue pairs of the parent's network card.
///
/// # Errors
///
/// Fails if the device does not exist or is not usable, and on hosts other than Linux.
pub fn open_tap(name: &str, queues: u32) -> Result<NewNetwork<OwnedFd>, Error> {
    let (files, mtu) = open_device(name, queues)?;
    let (device, other_queues) = files;
    Ok(NewNetwork {
        device,
        other_queues,
        mtu,
        tap: Some(name.to_owned()),
        rules: None,
        address: None,
        ports: Vec::new(),
        vhost: Vec::new(),
    })
}

/// Opens the files with which the host kernel serves a network card with `vhost`. `queues` is its
/// number of queue pairs. They belong in [`NewNetwork::vhost`]. Without them, Kiln serves the card
/// of a child itself.
///
/// # Errors
///
/// Fails if the host has no vhost-net, or refuses access to it, or if a request has no room for the
/// files.
pub fn open_vhost(queues: u32) -> Result<Vec<OwnedFd>, Error> {
    open_repeatedly(Path::new(VHOST_NET), queues).map_err(Error::Vhost)
}

/// Opens a file for reading and writing this many times. The number can come from the process of a
/// VM, and must not use up the files of this program.
fn open_repeatedly(path: &Path, count: u32) -> io::Result<Vec<OwnedFd>> {
    if usize::try_from(count).is_ok_and(|count| count > MAX_PASSED_FILES) {
        let reason = format!("{count} queue pairs have more files than a request");
        return Err(io::Error::new(ErrorKind::InvalidInput, reason));
    }
    let open = |_| {
        let file = OpenOptions::new().read(true).write(true).open(path);
        file.map(OwnedFd::from)
    };
    (0..count).map(open).collect()
}

/// Returns the spec of a parent for [`open_vhost_of_child`]. `client` is that of its process. If
/// this process is from Kiln 1.0, it refuses the files, so no card has `vhost` in the result.
///
/// # Errors
///
/// Fails if a card has `vhost`, and the process does not report its version.
pub fn without_unaccepted_vhost(client: &Client, mut parent: VmSpec) -> Result<VmSpec, Error> {
    let has_vhost = parent.networks.iter().any(|card| card.vhost);
    if has_vhost && !client.version()?.accepts_vhost_files() {
        for card in &mut parent.networks {
            card.vhost = false;
        }
    }
    Ok(parent)
}

/// Opens the files of [`open_vhost`] for a child of the network card `parent`. There are none if
/// the card does not have `vhost`, or if the host does not offer vhost-net to this process.
#[must_use]
pub fn open_vhost_of_child(parent: &NetworkSpec) -> Vec<OwnedFd> {
    if !parent.vhost {
        return Vec::new();
    }
    open_vhost(parent.queues).unwrap_or_else(|error| {
        log::warn!("Kiln serves the network card of a child itself: {error}");
        Vec::new()
    })
}

/// The file of the first queue of a tap device, and those of the others.
type QueueFiles = (OwnedFd, Vec<OwnedFd>);

/// Opens a tap device, and returns its files and its MTU.
#[cfg(target_os = "linux")]
fn open_device(name: &str, queues: u32) -> Result<(QueueFiles, u16), Error> {
    let queue_count = usize::try_from(queues).unwrap_or(usize::MAX);
    match kiln_tap::Tap::open(name, queue_count) {
        Ok(tap) => {
            let mtu = tap.mtu();
            Ok((tap.into_files(), mtu))
        }
        Err(error) => Err(Error::Tap {
            name: name.to_owned(),
            code: error.code(),
            source: io::Error::other(error),
        }),
    }
}

/// Fails, because Kiln uses the tap devices of Linux.
#[cfg(not(target_os = "linux"))]
fn open_device(name: &str, _queues: u32) -> Result<(QueueFiles, u16), Error> {
    Err(Error::Tap {
        name: name.to_owned(),
        code: kiln_error_codes::ErrorCode::TapNotAllowed,
        source: ErrorKind::Unsupported.into(),
    })
}

/// Creates an empty overlay for a disk without `direct_io`: see [`create_overlay_for`].
///
/// # Errors
///
/// Fails if the file exists already or cannot be created.
pub fn create_overlay(location: &OverlayLocation) -> Result<NewOverlay<OwnedFd>, Error> {
    create_overlay_with(location, PageCache::Used)
}

/// Creates an empty overlay for a fork of `disk`, the disk in the spec of the parent. If this is a
/// [file](OverlayLocation::File), the caller has to remove it if no VM uses it after all.
///
/// # Errors
///
/// Fails if the file exists already or cannot be created, or if the disk has `direct_io` and the
/// file system does not support it.
pub fn create_overlay_for(
    disk: &DiskSpec,
    location: &OverlayLocation,
) -> Result<NewOverlay<OwnedFd>, Error> {
    create_overlay_with(location, page_cache_of(disk))
}

/// Creates an empty overlay that uses or bypasses the page cache of the host.
fn create_overlay_with(
    location: &OverlayLocation,
    page_cache: PageCache,
) -> Result<NewOverlay<OwnedFd>, Error> {
    let (OverlayLocation::File(path) | OverlayLocation::Temporary(path)) = location;
    let failed = |source| Error::Overlay {
        path: path.clone(),
        source,
    };
    let path = absolute(path).map_err(failed)?;
    let (writable, readable) = match location {
        OverlayLocation::File(_) => create_twice_opened(&path, page_cache),
        OverlayLocation::Temporary(_) => create_unnamed(&path, page_cache),
    }
    .map_err(failed)?;
    let (overlay, temporary_overlay) = match location {
        OverlayLocation::File(_) => (Some(path), None),
        OverlayLocation::Temporary(_) => (None, Some(path)),
    };
    Ok(NewOverlay {
        overlay,
        temporary_overlay,
        writable: writable.into(),
        readable: readable.into(),
    })
}

/// Creates a file and opens it for writing and again for reading only. The overlay becomes a layer
/// of other VMs at the next fork, and they get the second file, so that they cannot change it.
pub(crate) fn create_twice_opened(path: &Path, page_cache: PageCache) -> io::Result<(File, File)> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).mode(OVERLAY_MODE);
    let writable = create(page_cache.apply_to(&mut options), path, page_cache)?;
    match open_readable(path, page_cache) {
        Ok(readable) => Ok((writable, readable)),
        Err(error) => {
            // The first error is the cause.
            let _ = fs::remove_file(path);
            Err(error)
        }
    }
}

/// Opens an overlay or a layer for reading only.
pub(crate) fn open_readable(path: &Path, page_cache: PageCache) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    open(page_cache.apply_to(&mut options), path, page_cache)
}

/// Creates a file on the file system of a directory and removes its name.
fn create_unnamed(directory: &Path, page_cache: PageCache) -> io::Result<(File, File)> {
    // Not every file system supports `O_TMPFILE`, so the file has a name for a moment. The keys of
    // `RandomState` are random, so no other file has the same name.
    let number = RandomState::new().hash_one(process::id());
    let path = directory.join(format!(".kiln-overlay-{number:016x}"));
    let files = create_twice_opened(&path, page_cache);
    // The file can exist although the open has failed.
    let removed = fs::remove_file(path);
    let files = files?;
    removed?;
    Ok(files)
}

/// Names for new overlays beside existing ones: the name of the existing overlay and a number.
///
/// A value of this type remembers the last number for each overlay, so that many children do not
/// all try the same names.
#[derive(Debug, Default)]
pub struct OverlayNames {
    /// The last number that was tried, keyed by the path without a number.
    last: HashMap<PathBuf, u32>,
}

impl OverlayNames {
    /// Creates an empty overlay beside an existing one, for a disk without `direct_io`: see
    /// [`Self::create_beside_for`].
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be created.
    pub fn create_beside(&mut self, path: &Path) -> Result<NewOverlay<OwnedFd>, Error> {
        self.create_next(path, PageCache::Used)
    }

    /// Creates an empty overlay for a fork of `disk` beside its existing one, `path`, under the
    /// next free name. After a fork of `web.overlay` or `web.overlay.3`, that is for example
    /// `web.overlay.4`.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be created, or if the disk has `direct_io` and the file system does
    /// not support it.
    pub fn create_beside_for(
        &mut self,
        disk: &DiskSpec,
        path: &Path,
    ) -> Result<NewOverlay<OwnedFd>, Error> {
        self.create_next(path, page_cache_of(disk))
    }

    /// Creates an empty overlay beside an existing one, under the next free name.
    fn create_next(
        &mut self,
        path: &Path,
        page_cache: PageCache,
    ) -> Result<NewOverlay<OwnedFd>, Error> {
        let first = without_number(path);
        let last = self.last.entry(first.clone()).or_default();
        loop {
            *last = last.saturating_add(1);
            let mut name = first.clone().into_os_string();
            name.push(format!(".{last}"));
            match create_overlay_with(&OverlayLocation::File(name.into()), page_cache) {
                Err(Error::Overlay { source, .. })
                    if source.kind() == ErrorKind::AlreadyExists && *last < u32::MAX => {}
                result => return result,
            }
        }
    }
}

/// Returns the path without the number that an earlier fork added.
fn without_number(path: &Path) -> PathBuf {
    let extension = path.extension().and_then(|extension| extension.to_str());
    let is_number = extension.is_some_and(|extension| extension.parse::<u32>().is_ok());
    if is_number {
        path.with_extension("")
    } else {
        path.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tmpfs before Linux 6.6 refuses direct I/O only after the creation of the file.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_refused_temporary_overlay_leaves_no_file() {
        let directory = Path::new("/dev/shm").join(format!("kiln-unnamed-{}", process::id()));
        fs::create_dir(&directory).unwrap();
        let error = create_unnamed(&directory, PageCache::Bypassed).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        // Fails if the directory contains a file.
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn the_number_of_queues_is_limited() {
        let path = Path::new("/dev/null");
        for count in [0, 1, 3] {
            let files = open_repeatedly(path, count).unwrap();
            assert_eq!(files.len(), usize::try_from(count).unwrap());
        }
        for count in [254, u32::MAX] {
            let error = open_repeatedly(path, count).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
        }
    }
}
